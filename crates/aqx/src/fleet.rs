use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aqx_client::{
    ActionError, CombatState, DeviceId, Direction, Event, Gear, GearStop, Handle, ItemId,
    NoticeKind, Phase, Server, Spot, api,
};
use aqx_script::{Armies, Cancel, Edit, Level, Outcome, Output, Registered};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::config::{self, OnStall, Script};
use crate::describe::describe;
use crate::record::{self, Recorder};
use crate::runner::{self, Job, Login, Note};
use crate::schedule::Schedule;

pub const LOG_LINES: usize = 1000;
const REPEATS_EVERY_MS: u64 = 10_000;
const REPEATS_EVERY_MAX_MS: u64 = 600_000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Aqx,
    Script,
    Server,
    Chat,
    Game,
    Sent,
    Received,
}

impl Channel {
    pub fn label(self) -> &'static str {
        match self {
            Channel::Aqx => "aqx",
            Channel::Script => "script",
            Channel::Server => "server",
            Channel::Chat => "chat",
            Channel::Game => "game",
            Channel::Sent => "sent",
            Channel::Received => "received",
        }
    }

    fn packet(direction: Direction) -> Channel {
        match direction {
            Direction::Out => Channel::Sent,
            Direction::In => Channel::Received,
        }
    }

    pub fn is_packet(self) -> bool {
        matches!(self, Channel::Sent | Channel::Received)
    }

    fn of(event: &Event) -> Channel {
        match event {
            Event::Phase(_) | Event::Ready { .. } | Event::Unreadable { .. } => Channel::Aqx,
            Event::Packet { direction, .. } => Channel::packet(*direction),
            Event::Notice { .. } => Channel::Server,
            Event::Chat { .. } | Event::Whisper { .. } => Channel::Chat,
            _ => Channel::Game,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub seq: u64,
    pub at_ms: u64,
    pub channel: Channel,
    pub text: String,
}

#[derive(Default)]
pub struct Log {
    lines: VecDeque<Line>,
    kept: HashMap<Channel, usize>,
    next: u64,
    original: u64,
    repeats: u64,
    repeats_since_ms: u64,
    repeated_at_ms: u64,
    repeats_every_ms: u64,
}

impl Log {
    pub fn push(&mut self, channel: Channel, text: String) {
        let at_ms = now_ms();
        if self
            .original()
            .is_some_and(|l| l.channel == channel && l.text == text)
        {
            self.flush_repeats_due(at_ms);
            if self.repeats == 0 {
                self.repeats_since_ms = at_ms;
            }
            self.repeats += 1;
            self.repeated_at_ms = at_ms;
            return;
        }
        self.flush_repeats();
        self.original = self.next;
        self.repeats_every_ms = REPEATS_EVERY_MS;
        self.insert(Line {
            seq: self.next,
            at_ms,
            channel,
            text,
        });
    }

    fn insert(&mut self, line: Line) {
        self.next = line.seq + 1;
        let channel = line.channel;
        self.lines.push_back(line);
        let kept = self.kept.entry(channel).or_default();
        *kept += 1;
        if *kept > LOG_LINES {
            *kept -= 1;
            if let Some(at) = self.lines.iter().position(|l| l.channel == channel) {
                self.lines.remove(at);
            }
        }
    }

    fn original(&self) -> Option<&Line> {
        let at = self.lines.partition_point(|l| l.seq < self.original);
        self.lines.get(at).filter(|l| l.seq == self.original)
    }

    fn flush_repeats_due(&mut self, now_ms: u64) {
        let quiet = now_ms.saturating_sub(self.repeated_at_ms) >= REPEATS_EVERY_MS;
        let overdue = now_ms.saturating_sub(self.repeats_since_ms) >= self.repeats_every_ms;
        if quiet || overdue {
            self.flush_repeats();
        }
    }

    fn flush_repeats(&mut self) {
        if self.repeats == 0 {
            return;
        }
        let count = std::mem::take(&mut self.repeats);
        self.repeats_every_ms = (self.repeats_every_ms * 2).min(REPEATS_EVERY_MAX_MS);
        let Some(original) = self.original() else {
            return;
        };
        let times = if count == 1 { "time" } else { "times" };
        let line = Line {
            seq: self.next,
            at_ms: self.repeated_at_ms,
            channel: original.channel,
            text: format!("repeated {count} more {times}: {}", original.text),
        };
        self.insert(line);
    }

    pub fn since(&mut self, seq: u64) -> impl DoubleEndedIterator<Item = &Line> {
        self.flush_repeats_due(now_ms());
        let skip = self.lines.partition_point(|l| l.seq < seq);
        self.lines.range(skip..)
    }

    #[cfg(test)]
    pub fn lines(&self) -> impl DoubleEndedIterator<Item = &Line> {
        self.lines.iter()
    }
}

pub enum Link {
    Offline {
        why: Option<String>,
    },
    Connecting,
    Waiting {
        why: String,
        until: Instant,
    },
    Session {
        session: Handle,
        server: String,
        since: Instant,
    },
}

pub enum Run {
    Idle,
    Starting { script: PathBuf },
    Running { script: PathBuf, cancel: Cancel },
    Restarting { script: PathBuf, at: Instant },
    Ended { script: PathBuf, how: Ended },
}

pub enum Ended {
    Finished,
    Stopped(Option<String>),
    Failed(String),
    Closed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    pub id: u64,
    pub script: Script,
    #[serde(default)]
    pub scheduled: bool,
}

enum Return {
    Idle,
    Offline,
}

enum Moment {
    Offline,
    Idle,
    Busy(Script),
    Paused,
    Changing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "ResumeWire")]
pub struct Resume {
    pub name: String,
    pub online: bool,
    pub script: Option<Script>,
    pub queue: Vec<Script>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ResumeWire {
    Before(String, Option<Script>),
    Now {
        name: String,
        online: bool,
        script: Option<Script>,
        queue: Vec<Script>,
    },
}

impl From<ResumeWire> for Resume {
    fn from(wire: ResumeWire) -> Resume {
        match wire {
            ResumeWire::Before(name, script) => Resume {
                name,
                online: true,
                script,
                queue: Vec::new(),
            },
            ResumeWire::Now {
                name,
                online,
                script,
                queue,
            } => Resume {
                name,
                online,
                script,
                queue,
            },
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub kills: u64,
    pub deaths: u64,
    pub drops: u64,
    pub gold_from: Option<u64>,
}

pub struct Board {
    pub link: Link,
    pub run: Run,
    pub status: String,
    pub registered: Registered,
    pub log: Log,
    pub stats: Stats,
    pub touched: HashMap<ItemId, Instant>,
    pub rep_from: HashMap<String, u32>,
    pub last: Option<Script>,
    pub recording: Option<Recorder>,
    pub queue: VecDeque<Queued>,
    queued_ids: u64,
    due: Vec<Option<Timestamp>>,
    scheduled: Option<u64>,
    returning: Option<Return>,
    requested: Option<(u64, Script)>,
    runs: u64,
    links: u64,
    session_link: u64,
    ready_at: Option<Instant>,
    queued_runs: usize,
    queued_logins: usize,
    last_progress: Instant,
    stalled: bool,
    stall_recoveries: u32,
    switched: Option<String>,
}

impl Default for Board {
    fn default() -> Board {
        Board {
            link: Link::Offline { why: None },
            run: Run::Idle,
            status: String::new(),
            registered: Registered::default(),
            log: Log::default(),
            stats: Stats::default(),
            touched: HashMap::new(),
            rep_from: HashMap::new(),
            last: None,
            recording: None,
            queue: VecDeque::new(),
            queued_ids: 0,
            due: Vec::new(),
            scheduled: None,
            returning: None,
            requested: None,
            runs: 0,
            links: 0,
            session_link: 0,
            ready_at: None,
            queued_runs: 0,
            queued_logins: 0,
            last_progress: Instant::now(),
            stalled: false,
            stall_recoveries: 0,
            switched: None,
        }
    }
}

impl Board {
    pub fn session(&self) -> Option<&Handle> {
        match &self.link {
            Link::Session { session, .. } => Some(session),
            _ => None,
        }
    }

    pub fn running(&self) -> bool {
        matches!(self.run, Run::Running { .. })
    }

    pub fn stalled(&self) -> bool {
        self.stalled && self.running()
    }

    fn progressed(&mut self, now: Instant) {
        self.last_progress = now;
        self.stalled = false;
    }

    fn earned(&mut self, now: Instant) {
        self.progressed(now);
        self.stall_recoveries = 0;
    }

    fn idle(&self) -> bool {
        let offline = match &self.link {
            Link::Offline { .. } => true,
            Link::Connecting | Link::Waiting { .. } => false,
            Link::Session { session, .. } => closed(session),
        };
        offline
            && self.queued_runs + self.queued_logins == 0
            && !matches!(
                self.run,
                Run::Starting { .. } | Run::Running { .. } | Run::Restarting { .. }
            )
    }

    pub fn paused(&self) -> bool {
        matches!(&self.run, Run::Running { cancel, .. } if cancel.is_paused())
    }

    fn moment(&self) -> Moment {
        if self.paused() {
            return Moment::Paused;
        }
        if self.idle() {
            return Moment::Offline;
        }
        let changing = self.queued_runs + self.queued_logins > 0
            || matches!(self.run, Run::Starting { .. })
            || !matches!(self.link, Link::Session { .. });
        match (&self.run, &self.last) {
            _ if changing => Moment::Changing,
            (Run::Running { .. } | Run::Restarting { .. }, Some(last)) => {
                Moment::Busy(last.clone())
            }
            _ => Moment::Idle,
        }
    }

    fn queue_at(&mut self, at: usize, script: Script, scheduled: bool) {
        self.queued_ids += 1;
        let id = self.queued_ids;
        self.queue.insert(
            at,
            Queued {
                id,
                script,
                scheduled,
            },
        );
    }

    fn script_output(&mut self, out: Output) {
        match out {
            Output::Log { level, text } => {
                let text = match level {
                    Level::Log => text,
                    Level::Warn => format!("warning: {text}"),
                    Level::Error => format!("error: {text}"),
                };
                self.log.push(Channel::Script, text);
            }
            Output::Status(text) if text == self.status => {}
            Output::Status(text) => {
                self.log.push(Channel::Script, format!("status: {text}"));
                self.status = text;
            }
            Output::Registered(registered) => self.registered = registered,
        }
    }

    pub(crate) fn record(&mut self, event: &Event) {
        let now = Instant::now();
        match event {
            Event::Killed { .. } => {
                self.stats.kills += 1;
                self.earned(now);
            }
            Event::Died => self.stats.deaths += 1,
            Event::DropOffered { id, .. } => {
                self.stats.drops += 1;
                self.touched.insert(*id, now);
            }
            Event::ItemChanged { id, .. } | Event::ItemReceived { id, .. } => {
                self.touched.insert(*id, now);
                self.earned(now);
            }
            Event::QuestCompleted { .. } | Event::Hit { .. } => self.earned(now),
            Event::Joined { .. } => self.progressed(now),
            Event::Ready { gold, .. } => {
                self.stats.gold_from.get_or_insert(*gold);
            }
            Event::Phase(Phase::Ready) => self.ready_at = Some(now),
            Event::Phase(_) => self.ready_at = None,
            _ => {}
        }
        let text = match event {
            Event::Notice {
                kind: NoticeKind::Server,
                text,
            } => Some(text.clone()),
            _ => describe(event),
        };
        if let Some(text) = text {
            self.log.push(Channel::of(event), text);
        }
    }
}

enum Command {
    Login { link: u64 },
    Run { script: Script, run: u64 },
    Logout,
}

pub struct Account {
    pub name: String,
    pub user: String,
    pub server: String,
    script: Option<Script>,
    auto_run: bool,
    schedules: Vec<Schedule>,
    relogin_every: Option<Duration>,
    restart_on_error: bool,
    resume: bool,
    room: Option<u32>,
    stall_after: Duration,
    on_stall: OnStall,
    gear: BTreeMap<String, Gear>,
    gearing: AtomicBool,
    commanded: AtomicBool,
    seen: Mutex<config::Account>,
    board: Mutex<Board>,
    relinked: Condvar,
    commands: Sender<Command>,
}

impl Account {
    pub fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn say(&self, text: impl Into<String>) {
        self.board().log.push(Channel::Aqx, text.into());
    }

    pub fn script(&self) -> Option<&Script> {
        self.script.as_ref()
    }

    fn login_script(&self) -> Option<Script> {
        self.script.clone().filter(|_| self.auto_run)
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn commanded(&self) -> bool {
        self.commanded.load(Ordering::SeqCst)
    }

    pub fn resumes(&self) -> bool {
        self.resume
    }

    pub fn idle(&self) -> bool {
        self.board().idle()
    }

    fn server_for(&self, board: &Board) -> String {
        board
            .switched
            .clone()
            .unwrap_or_else(|| self.server.clone())
    }

    pub fn switch(&self, server: String) -> Result<(), &'static str> {
        {
            let mut board = self.board();
            if let Link::Session {
                session,
                server: on,
                ..
            } = &board.link
                && on.eq_ignore_ascii_case(&server)
                && !closed(session)
            {
                return Err("already on that server");
            }
            board.switched = Some(server);
        }
        self.relogin();
        Ok(())
    }

    pub fn relogin(&self) {
        self.commanded.store(true, Ordering::SeqCst);
        let mut board = self.board();
        let running = matches!(
            board.run,
            Run::Starting { .. } | Run::Running { .. } | Run::Restarting { .. }
        );
        let script =
            if running { board.last.clone() } else { None }.or_else(|| self.login_script());
        let scheduled = running && board.scheduled == Some(board.runs);
        board.runs += 1;
        board.scheduled = scheduled.then_some(board.runs);
        if let Run::Running { cancel, .. } = &board.run {
            cancel.cancel();
        }
        board
            .log
            .push(Channel::Aqx, "logging out to log in again".into());
        self.relink(&mut board);
        if let Some(script) = script {
            self.queue_run(&mut board, script);
        }
    }

    pub fn login(&self) -> Result<(), &'static str> {
        self.log_in(self.login_script())
    }

    pub fn login_only(&self) -> Result<(), &'static str> {
        self.log_in(None)
    }

    fn log_in(&self, script: Option<Script>) -> Result<(), &'static str> {
        self.commanded.store(true, Ordering::SeqCst);
        let mut board = self.board();
        if board.queued_logins > 0 || matches!(board.link, Link::Connecting | Link::Waiting { .. })
        {
            return Err("already logging in");
        }
        if board.session().is_some_and(|s| !closed(s)) {
            return Err("already online");
        }
        board.returning = None;
        board.queued_logins += 1;
        self.send(Command::Login { link: board.links });
        if let Some(script) = script {
            self.queue_run(&mut board, script);
        }
        Ok(())
    }

    pub fn run(&self, script: Script) {
        self.commanded.store(true, Ordering::SeqCst);
        let mut board = self.board();
        board.returning = None;
        self.start(&mut board, script, false);
    }

    fn start(&self, board: &mut Board, script: Script, scheduled: bool) {
        board.runs += 1;
        board.scheduled = scheduled.then_some(board.runs);
        if let Run::Running { cancel, .. } = &board.run {
            cancel.cancel();
        }
        self.queue_run(board, script);
    }

    fn queue_run(&self, board: &mut Board, script: Script) {
        board.queued_runs += 1;
        board.requested = Some((board.runs, script.clone()));
        self.send(Command::Run {
            script,
            run: board.runs,
        });
    }

    pub fn enqueue(&self, script: Script) {
        let mut board = self.board();
        let end = board.queue.len();
        board.queue_at(end, script, false);
    }

    pub fn unqueue(&self, id: u64) -> Result<(), &'static str> {
        let mut board = self.board();
        let at = queued_at(&board, id)?;
        board.queue.remove(at);
        Ok(())
    }

    pub fn move_queued(&self, id: u64, to: usize) -> Result<(), &'static str> {
        let mut board = self.board();
        let at = queued_at(&board, id)?;
        let item = board.queue.remove(at).expect("queued_at found it");
        let to = to.min(board.queue.len());
        board.queue.insert(to, item);
        Ok(())
    }

    pub fn set_queued_args(
        &self,
        id: u64,
        args: Vec<(String, String)>,
    ) -> Result<(), &'static str> {
        let mut board = self.board();
        let at = queued_at(&board, id)?;
        board.queue[at].script.args = args;
        Ok(())
    }

    pub fn clear_queue(&self) -> Result<(), &'static str> {
        let mut board = self.board();
        if board.queue.is_empty() {
            return Err("the queue is empty");
        }
        board.queue.clear();
        Ok(())
    }

    pub fn next(&self) -> Result<(), &'static str> {
        self.commanded.store(true, Ordering::SeqCst);
        let mut board = self.board();
        let next = board.queue.pop_front().ok_or("the queue is empty")?;
        board.returning = None;
        self.start(&mut board, next.script, next.scheduled);
        Ok(())
    }

    fn advance(&self, run: u64) {
        let mut board = self.board();
        if board.runs != run {
            return;
        }
        let more_scheduled = board.queue.front().is_some_and(|q| q.scheduled);
        match board.returning.take() {
            Some(back) if !more_scheduled => {
                board
                    .log
                    .push(Channel::Aqx, "the scheduled scripts are done".into());
                if let Return::Offline = back {
                    let _ = self.log_out(&mut board);
                }
            }
            back => {
                board.returning = back;
                if let Some(next) = board.queue.pop_front() {
                    self.start(&mut board, next.script, next.scheduled);
                }
            }
        }
    }

    fn resumable(&self) -> Resume {
        let board = self.board();
        let running = matches!(
            board.run,
            Run::Starting { .. } | Run::Running { .. } | Run::Restarting { .. }
        );
        let mut queue = board
            .queue
            .iter()
            .filter(|q| !q.scheduled)
            .map(|q| q.script.clone());
        let current = board
            .requested
            .as_ref()
            .filter(|(run, _)| *run == board.runs && (running || board.queued_runs > 0))
            .map(|(_, script)| script.clone());
        let script = match (board.scheduled == Some(board.runs), &board.returning) {
            _ if current.is_none() => None,
            (false, _) => current,
            (true, None) => queue.next(),
            (true, Some(_)) => None,
        };
        Resume {
            name: self.name.clone(),
            online: !board.idle() && !matches!(board.returning, Some(Return::Offline)),
            script,
            queue: queue.collect(),
        }
    }

    fn scheduled(&self, run: u64) -> bool {
        self.board().scheduled == Some(run)
    }

    fn held(&self, run: u64) {
        let mut board = self.board();
        if board.runs == run {
            board.returning = None;
        }
    }

    pub fn restart(&self) -> Result<(), &'static str> {
        let mut board = self.board();
        let script = board.last.clone().or_else(|| self.script.clone());
        let script = script.ok_or("no script to restart")?;
        let scheduled = board.scheduled == Some(board.runs);
        self.commanded.store(true, Ordering::SeqCst);
        self.start(&mut board, script, scheduled);
        Ok(())
    }

    pub fn upcoming(&self, board: &Board) -> Option<(Vec<String>, Timestamp)> {
        let at = board.due.iter().flatten().min().copied()?;
        let labels = self
            .schedules
            .iter()
            .zip(&board.due)
            .filter(|(_, due)| **due == Some(at))
            .map(|(schedule, _)| schedule.label())
            .collect();
        Some((labels, at))
    }

    fn fire_due(&self, now: Timestamp) {
        let mut board = self.board();
        let (missed, due): (Vec<usize>, Vec<usize>) = (0..board.due.len())
            .filter(|&i| board.due[i].is_some_and(|at| at <= now))
            .partition(|&i| board.due[i].is_some_and(|at| now.duration_since(at) > SCHEDULE_LATE));
        let names = |at: &[usize]| {
            at.iter()
                .map(|&i| self.schedules[i].label())
                .collect::<Vec<_>>()
                .join(", ")
        };
        if !missed.is_empty() {
            for &i in &missed {
                board.due[i] = self.schedules[i].next_after(now);
            }
            let text = format!("schedule: missed {}", names(&missed));
            board.log.push(Channel::Aqx, text);
        }
        if due.is_empty() {
            return;
        }
        let all = names(&due);
        let moment = board.moment();
        if let Moment::Changing = moment {
            return;
        }
        for &i in &due {
            board.due[i] = self.schedules[i].next_after(now);
        }
        let relogin = due.iter().any(|&i| self.schedules[i].relogin);
        let with_script: Vec<usize> = due
            .iter()
            .copied()
            .filter(|&i| self.schedules[i].script.is_some())
            .collect();
        let names = names(&with_script);
        let mut scripts = with_script
            .iter()
            .filter_map(|&i| self.schedules[i].script.clone());
        let first = scripts.next();
        let rest: Vec<Script> = scripts.collect();
        let busy_scheduled = board.scheduled == Some(board.runs);
        let relogging = relogin && matches!(moment, Moment::Busy(_) | Moment::Idle);
        if relogging {
            self.relink(&mut board);
        }
        let then = match (moment, first) {
            (Moment::Changing, _) => unreachable!("returned above"),
            (Moment::Paused, _) => Some(format!("skipped {all}: the script is paused")),
            (Moment::Offline, None) => Some(format!("skipped {all}: the account is offline")),
            (Moment::Busy(current), first) if busy_scheduled => {
                let at = board.queue.iter().take_while(|q| q.scheduled).count();
                for (i, script) in first.into_iter().chain(rest).enumerate() {
                    board.queue_at(at + i, script, true);
                }
                if relogging {
                    self.start(&mut board, current, true);
                }
                (!with_script.is_empty())
                    .then(|| format!("{names} runs after the scheduled script"))
            }
            (Moment::Busy(current), None) => {
                let text = format!("{} starts again after", current.path.display());
                self.start(&mut board, current, false);
                Some(text)
            }
            (Moment::Busy(current), Some(first)) => {
                let text = format!(
                    "stopping {} to run {names}; it starts again after",
                    current.path.display()
                );
                board.queue_at(0, current, false);
                for (i, script) in rest.into_iter().enumerate() {
                    board.queue_at(i, script, true);
                }
                self.start(&mut board, first, true);
                Some(text)
            }
            (Moment::Idle, None) => None,
            (Moment::Idle, Some(first)) => {
                board.returning = Some(Return::Idle);
                for (i, script) in rest.into_iter().enumerate() {
                    board.queue_at(i, script, true);
                }
                self.start(&mut board, first, true);
                Some(format!("running {names}"))
            }
            (Moment::Offline, Some(first)) => {
                board.returning = Some(Return::Offline);
                for (i, script) in rest.into_iter().enumerate() {
                    board.queue_at(i, script, true);
                }
                board.queued_logins += 1;
                self.send(Command::Login { link: board.links });
                self.start(&mut board, first, true);
                Some(format!("logging in to run {names}"))
            }
        };
        let text = [
            relogging.then(|| "logging out and back in".to_owned()),
            then,
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("; ");
        board.log.push(Channel::Aqx, format!("schedule: {text}"));
    }

    fn relink(&self, board: &mut Board) {
        self.send(Command::Logout);
        board.queued_logins += 1;
        self.send(Command::Login { link: board.links });
    }

    fn relogin_if_due(&self, now: Instant) {
        let Some(every) = self.relogin_every else {
            return;
        };
        let mut board = self.board();
        let Some(ready_at) = board.ready_at else {
            return;
        };
        if now.saturating_duration_since(ready_at) < every
            || board.session_link != board.links
            || matches!(&board.run, Run::Running { cancel, .. } if cancel.is_cancelled())
        {
            return;
        }
        let current = match board.moment() {
            Moment::Busy(current) => Some(current),
            Moment::Idle => None,
            Moment::Paused | Moment::Changing | Moment::Offline => return,
        };
        let text = format!(
            "online for {} min; logging out and back in",
            every.as_secs() / 60
        );
        board.log.push(Channel::Aqx, text);
        self.relink(&mut board);
        if let Some(current) = current {
            let scheduled = board.scheduled == Some(board.runs);
            self.start(&mut board, current, scheduled);
        }
    }

    pub fn stop(&self) -> Result<(), &'static str> {
        let mut board = self.board();
        board.returning = None;
        board.runs += 1;
        let pending = board.queued_runs > 0;
        match &board.run {
            Run::Running { cancel, .. } => {
                cancel.cancel();
                Ok(())
            }
            Run::Starting { .. } => Ok(()),
            Run::Restarting { script, .. } => {
                board.run = Run::Ended {
                    script: script.clone(),
                    how: Ended::Stopped(None),
                };
                Ok(())
            }
            _ if pending => Ok(()),
            _ => Err("no script is running"),
        }
    }

    pub fn pause(&self) -> Result<(), &'static str> {
        match &self.board().run {
            Run::Running { script, .. } if is_skua(script) => Err("Skua scripts can't pause"),
            Run::Running { cancel, .. } if cancel.is_paused() => Err("already paused"),
            Run::Running { cancel, .. } => {
                cancel.pause();
                Ok(())
            }
            _ => Err("no script is running"),
        }
    }

    pub fn edit(&self, edit: Edit) -> Result<(), &'static str> {
        match &self.board().run {
            Run::Running { cancel, .. } => cancel.edit(edit),
            _ => Err("no script is running"),
        }
    }

    pub fn resume(&self) -> Result<(), &'static str> {
        let mut board = self.board();
        match &board.run {
            Run::Running { cancel, .. } if cancel.is_paused() => cancel.resume(),
            _ => return Err("not paused"),
        }
        board.progressed(Instant::now());
        Ok(())
    }

    pub fn logout(&self) -> Result<(), &'static str> {
        self.log_out(&mut self.board())
    }

    fn log_out(&self, board: &mut Board) -> Result<(), &'static str> {
        board.returning = None;
        board.switched = None;
        board.runs += 1;
        board.links += 1;
        self.relinked.notify_all();
        let pending = board.queued_runs + board.queued_logins > 0;
        let busy = matches!(board.run, Run::Starting { .. } | Run::Restarting { .. });
        if let Run::Restarting { script, .. } = &board.run {
            board.run = Run::Ended {
                script: script.clone(),
                how: Ended::Stopped(None),
            };
        }
        match (&board.run, &board.link) {
            (Run::Running { cancel, .. }, _) => cancel.cancel(),
            (_, Link::Session { session, .. }) if !closed(session) => session.logout(),
            (_, Link::Connecting | Link::Waiting { .. }) => {}
            _ if pending || busy => {}
            _ => return Err("already offline"),
        }
        self.send(Command::Logout);
        Ok(())
    }

    pub fn record(self: &Arc<Self>, path: Option<PathBuf>) -> Result<(), String> {
        let mut board = self.board();
        if let Some(recorder) = &board.recording {
            return Err(format!(
                "already recording to {}",
                recorder.path().display()
            ));
        }
        let Some(session) = board.session().filter(|s| !closed(s)).cloned() else {
            return Err("log in first".into());
        };
        let recorder = match path {
            Some(path) => {
                Recorder::create(&path).map_err(|e| format!("{}: {e}", path.display()))?
            }
            None => record::recordings()
                .and_then(|dir| Recorder::create_new_in(&dir, &self.name))
                .map_err(|e| e.to_string())?,
        };
        self.show_packets(&recorder, &session);
        board.log.push(
            Channel::Aqx,
            format!("recording packets to {}", recorder.path().display()),
        );
        board.recording = Some(recorder);
        Ok(())
    }

    fn show_packets(self: &Arc<Self>, recorder: &Recorder, session: &Handle) {
        let account = Arc::downgrade(self);
        recorder.watch(session, move |direction, text| {
            if let Some(account) = account.upgrade() {
                account
                    .board()
                    .log
                    .push(Channel::packet(direction), text.to_owned());
            }
        });
    }

    pub fn stop_recording(&self) -> Result<(), &'static str> {
        let mut board = self.board();
        let recorder = board.recording.take().ok_or("not recording")?;
        board.log.push(
            Channel::Aqx,
            format!("stopped recording to {}", recorder.path().display()),
        );
        Ok(())
    }

    pub fn pick_up(self: &Arc<Self>, items: Vec<ItemId>) -> Result<(), &'static str> {
        let session = self.board().session().cloned().ok_or("offline")?;
        let account = Arc::clone(self);
        thread::spawn(move || {
            for item in items {
                if let Err(e) = session.pick_drop(item).wait() {
                    account.say(format!("couldn't pick up a drop: {e}"));
                }
            }
        });
        Ok(())
    }

    pub fn reject(&self, items: Vec<ItemId>) -> Result<(), &'static str> {
        let session = self.board().session().cloned().ok_or("offline")?;
        for item in items {
            if let Err(e) = session.reject_drop(item).wait() {
                self.say(format!("couldn't reject a drop: {e}"));
            }
        }
        Ok(())
    }

    pub fn gear_sets(&self) -> impl Iterator<Item = &str> {
        self.gear.keys().map(String::as_str)
    }

    pub fn equip_set(self: &Arc<Self>, name: &str) -> Result<(), &'static str> {
        let gear = self.gear.get(name).cloned().ok_or("no such gear set")?;
        let session = self.board().session().cloned().ok_or("offline")?;
        if self.gearing.swap(true, Ordering::SeqCst) {
            return Err("a gear set is still going on");
        }
        let (account, name) = (Arc::clone(self), name.to_owned());
        thread::spawn(move || {
            match session.equip_gear(&gear, &GearStop::default()) {
                Ok(missing) if missing.is_empty() => account.say(format!("equipped {name}")),
                Ok(missing) => {
                    let lacking: Vec<String> = missing
                        .iter()
                        .map(|m| format!("{} ({})", m.item, m.why))
                        .collect();
                    account.say(format!("equipped {name} without {}", lacking.join(", ")));
                }
                Err(e) => account.say(format!("couldn't equip {name}: {e}")),
            }
            account.gearing.store(false, Ordering::SeqCst);
        });
        Ok(())
    }

    pub fn equip(self: &Arc<Self>, item: ItemId) -> Result<(), &'static str> {
        let pending = self.board().session().ok_or("offline")?.equip(item);
        let account = Arc::clone(self);
        thread::spawn(move || {
            if let Err(e) = pending.wait() {
                account.say(format!("couldn't equip that item: {e}"));
            }
        });
        Ok(())
    }
}

fn queued_at(board: &Board, id: u64) -> Result<usize, &'static str> {
    board
        .queue
        .iter()
        .position(|q| q.id == id)
        .ok_or("that script already left the queue")
}

fn is_skua(script: &Path) -> bool {
    script
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cs"))
}

fn leave_combat(session: &Handle) {
    let world = session.snapshot();
    let fighting = matches!(world.phase, Phase::Ready)
        && world
            .me
            .as_ref()
            .is_some_and(|me| me.state == CombatState::InCombat);
    if fighting {
        let _ = session.exit_combat().wait();
    }
}

fn locator(fleet: Accounts, server: String) -> impl Fn(&str) -> Option<Spot> + Send {
    move |name| {
        let accounts = fleet.read().unwrap_or_else(PoisonError::into_inner).clone();
        accounts.iter().find_map(|account| {
            let session = match &account.board().link {
                Link::Session {
                    session,
                    server: on,
                    ..
                } if on.eq_ignore_ascii_case(&server) => session.clone(),
                _ => return None,
            };
            let world = session.snapshot();
            let (Phase::Ready, Some(me), Some(room)) = (&world.phase, &world.me, &world.room)
            else {
                return None;
            };
            me.name.eq_ignore_ascii_case(name).then(|| Spot {
                map: room.name.clone(),
                cell: room.cell.clone(),
                pad: room.pad.clone(),
            })
        })
    }
}

fn closed(session: &Handle) -> bool {
    matches!(session.snapshot().phase, Phase::Closed { .. })
}

const SCHEDULE_LATE: jiff::SignedDuration = jiff::SignedDuration::from_secs(60);
const WATCH_EVERY: Duration = Duration::from_secs(2);
const LOGIN_RETRY_MAX: Duration = Duration::from_secs(300);

enum Failure {
    Retry(String),
    Stop(String),
}

impl Failure {
    fn into_reason(self) -> String {
        match self {
            Failure::Retry(why) | Failure::Stop(why) => why,
        }
    }
}
const LAST_LINES: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastLines {
    pub name: String,
    pub user: String,
    pub lines: Vec<Line>,
}

type Accounts = Arc<RwLock<Vec<Arc<Account>>>>;

const LOGIN_GAP: Duration = Duration::from_secs(2);
const LOGIN_JITTER: Duration = Duration::from_secs(1);

struct Spacing {
    gap: Duration,
    jitter: Duration,
    next: Mutex<Option<Instant>>,
}

impl Spacing {
    fn new(gap: Duration, jitter: Duration) -> Spacing {
        Spacing {
            gap,
            jitter,
            next: Mutex::new(None),
        }
    }

    fn reserve(&self) -> Instant {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        let start = next.map_or(now, |at| at.max(now));
        let fraction = RandomState::new().hash_one(()) as f64 / u64::MAX as f64;
        *next = Some(start + self.gap + self.jitter.mul_f64(fraction));
        start
    }

    fn wait(&self) {
        thread::sleep(self.reserve().saturating_duration_since(Instant::now()));
    }
}

pub struct Fleet {
    device: DeviceId,
    accounts: Accounts,
    logins: Arc<Spacing>,
    armies: Armies,
}

impl Fleet {
    pub fn new(device: DeviceId, armies: Armies) -> Fleet {
        Fleet {
            device,
            accounts: Accounts::default(),
            logins: Arc::new(Spacing::new(LOGIN_GAP, LOGIN_JITTER)),
            armies,
        }
    }

    pub fn accounts(&self) -> Vec<Arc<Account>> {
        self.accounts
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn add_new(&self, configs: Vec<config::Account>) -> Vec<String> {
        let mut accounts = self
            .accounts
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let mut added = Vec::new();
        for config in configs {
            if accounts
                .iter()
                .any(|a| a.name.eq_ignore_ascii_case(&config.name))
            {
                continue;
            }
            added.push(config.name.clone());
            accounts.push(self.spawn(config));
        }
        added
    }

    fn spawn(&self, config: config::Account) -> Arc<Account> {
        let seen = Mutex::new(config.clone());
        let (commands, inbox) = mpsc::channel();
        let now = Timestamp::now();
        let board = Board {
            due: config.schedules.iter().map(|s| s.next_after(now)).collect(),
            ..Board::default()
        };
        let account = Arc::new(Account {
            name: config.name,
            user: config.user.clone(),
            server: config.server,
            script: config.script,
            auto_run: config.auto_run,
            schedules: config.schedules,
            relogin_every: config.relogin_every,
            restart_on_error: config.restart_on_error,
            resume: config.resume,
            room: config.room,
            stall_after: config.stall_after,
            on_stall: config.on_stall,
            gear: config.gear.clone(),
            gearing: AtomicBool::new(false),
            commanded: AtomicBool::new(false),
            seen,
            board: Mutex::new(board),
            relinked: Condvar::new(),
            commands,
        });
        let linked = Arc::new(Linked {
            account: Arc::clone(&account),
            fleet: Arc::clone(&self.accounts),
            logins: Arc::clone(&self.logins),
            armies: self.armies.clone(),
            login: Login {
                device: self.device.clone(),
                user: config.user,
                pass: config.password,
                client_version: config.client_version,
                relogin: config.relogin,
                api: None,
                record: None,
                gear: config.gear,
            },
        });
        thread::Builder::new()
            .name(format!("aqx-account-{}", account.name))
            .spawn(move || linked.work(&inbox))
            .expect("an account thread starts");
        account
    }

    pub fn watch(self: &Arc<Self>, path: PathBuf) {
        let fleet = Arc::downgrade(self);
        let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let mut seen = modified(&path);
        thread::spawn(move || {
            loop {
                thread::sleep(WATCH_EVERY);
                let Some(fleet) = fleet.upgrade() else {
                    return;
                };
                let now = modified(&path);
                if now == seen {
                    continue;
                }
                seen = now;
                if let Ok(accounts) = config::load_quietly(&path) {
                    fleet.refresh(accounts, &path);
                }
            }
        });
    }

    pub fn refresh(&self, configs: Vec<config::Account>, path: &Path) {
        let running = self.accounts();
        let mut fresh = Vec::new();
        for config in configs {
            let Some(account) = running
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case(&config.name))
            else {
                fresh.push(config);
                continue;
            };
            let mut seen = account.seen.lock().unwrap_or_else(PoisonError::into_inner);
            if *seen != config {
                *seen = config;
                drop(seen);
                account.say(format!(
                    "{} changed this account; the change applies once the session restarts (aqx down, then aqx)",
                    path.display()
                ));
            }
        }
        for name in self.add_new(fresh) {
            if let Some(account) = self.accounts().iter().find(|a| a.name == name) {
                account.say(format!("added from {}", path.display()));
            }
        }
    }

    pub fn last_lines(&self) -> Vec<LastLines> {
        self.accounts()
            .iter()
            .map(|account| {
                let mut board = account.board();
                let kept = board
                    .log
                    .since(0)
                    .rev()
                    .filter(|l| {
                        !matches!(l.channel, Channel::Chat | Channel::Game)
                            && !l.channel.is_packet()
                    })
                    .take(LAST_LINES);
                let mut lines: Vec<Line> = kept.cloned().collect();
                lines.reverse();
                LastLines {
                    name: account.name.clone(),
                    user: account.user.clone(),
                    lines,
                }
            })
            .collect()
    }

    pub fn idle(&self) -> bool {
        self.accounts().iter().all(|a| a.idle())
    }

    pub fn commanded(&self) -> bool {
        self.accounts().iter().any(|a| a.commanded())
    }

    pub fn scheduled(&self) -> bool {
        self.accounts().iter().any(|a| !a.schedules.is_empty())
    }

    pub fn relogin_due(&self, now: Instant) {
        for account in self.accounts() {
            account.relogin_if_due(now);
        }
    }

    pub fn fire_due(&self, now: Timestamp) {
        for account in self.accounts() {
            account.fire_due(now);
        }
    }

    pub fn logout_all(&self) {
        for account in self.accounts() {
            let _ = account.logout();
        }
    }

    pub fn resumable(&self) -> Vec<Resume> {
        self.accounts()
            .iter()
            .map(|a| a.resumable())
            .filter(|r| r.online || !r.queue.is_empty())
            .collect()
    }

    pub fn to_resume(&self) -> Vec<Resume> {
        self.accounts()
            .iter()
            .filter(|a| a.resume)
            .map(|a| a.resumable())
            .collect()
    }

    pub fn supervise(&self, now: Instant) {
        for account in self.accounts() {
            let recover = {
                let mut board = account.board();
                if self.armies.waiting(&account.name) {
                    board.progressed(now);
                }
                let due = matches!(&board.run, Run::Running { cancel, .. } if !cancel.is_paused())
                    && !board.stalled
                    && now.saturating_duration_since(board.last_progress) >= account.stall_after
                    && board
                        .session()
                        .is_some_and(|s| matches!(s.snapshot().phase, Phase::Ready));
                if !due {
                    continue;
                }
                board.stalled = true;
                let quiet = account.stall_after.as_secs();
                board.log.push(
                    Channel::Aqx,
                    format!("warning: stalled, no progress for {quiet} s"),
                );
                if account.on_stall == OnStall::Warn {
                    continue;
                }
                if board.stall_recoveries >= STALL_RECOVERIES {
                    board.log.push(
                        Channel::Aqx,
                        format!(
                            "warning: {STALL_RECOVERIES} recoveries in a row made no progress, leaving the script as it is"
                        ),
                    );
                    continue;
                }
                board.stall_recoveries += 1;
                account.on_stall
            };
            match recover {
                OnStall::Warn => {}
                OnStall::Restart => {
                    let _ = account.restart();
                }
                OnStall::Relogin => account.relogin(),
            }
        }
    }
}

const STALL_RECOVERIES: u32 = 3;
const RESTART_FIRST: Duration = Duration::from_secs(10);
const RESTART_MAX: Duration = Duration::from_secs(300);

struct Backoff {
    next: Duration,
}

impl Default for Backoff {
    fn default() -> Backoff {
        Backoff {
            next: RESTART_FIRST,
        }
    }
}

impl Backoff {
    fn after(&mut self, lasted: Duration) -> Duration {
        if lasted >= RESTART_MAX {
            self.next = RESTART_FIRST;
        }
        let delay = self.next;
        self.next = self.next.saturating_mul(2).min(RESTART_MAX);
        delay
    }
}

enum After {
    Next,
    Retry,
    Failed,
    Hold,
}

struct Linked {
    account: Arc<Account>,
    fleet: Accounts,
    logins: Arc<Spacing>,
    armies: Armies,
    login: Login,
}

impl Linked {
    fn work(self: Arc<Self>, inbox: &Receiver<Command>) {
        let mut restarts = Backoff::default();
        let mut pending = VecDeque::new();
        loop {
            let Some(command) = pending.pop_front().or_else(|| inbox.recv().ok()) else {
                return;
            };
            match command {
                Command::Login { link } => {
                    self.ensure_online(link, true);
                }
                Command::Run { script, run } => {
                    let Some(link) = self.take_run(&script, run) else {
                        continue;
                    };
                    let Some((session, server)) = self.ensure_online(link, false) else {
                        self.unstart();
                        continue;
                    };
                    let started = Instant::now();
                    match self.run(script.clone(), run, session, server) {
                        After::Next => {
                            self.account.advance(run);
                            continue;
                        }
                        After::Retry | After::Failed if self.account.scheduled(run) => {
                            self.account.say("the scheduled script failed; moving on");
                            self.account.advance(run);
                            continue;
                        }
                        After::Retry if self.account.restart_on_error => {}
                        After::Retry | After::Failed => continue,
                        After::Hold => {
                            self.account.held(run);
                            continue;
                        }
                    }
                    let delay = restarts.after(started.elapsed());
                    if !self.restarting(&script, run, delay) {
                        continue;
                    }
                    match inbox.recv_timeout(delay) {
                        Ok(Command::Login { link }) => {
                            self.account.board().queued_runs += 1;
                            pending.extend([Command::Login { link }, Command::Run { script, run }]);
                        }
                        Ok(command) => {
                            self.abandon_restart();
                            pending.push_back(command);
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            self.account.board().queued_runs += 1;
                            pending.push_back(Command::Run { script, run });
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                Command::Logout => self.logout(),
            }
        }
    }

    fn take_run(&self, script: &Script, run: u64) -> Option<u64> {
        let mut board = self.account.board();
        board.queued_runs -= 1;
        if board.runs != run {
            return None;
        }
        board.run = Run::Starting {
            script: script.path.clone(),
        };
        Some(board.links)
    }

    fn unstart(&self) {
        let mut board = self.account.board();
        if matches!(board.run, Run::Starting { .. }) {
            board.run = Run::Idle;
        }
    }

    fn restarting(&self, script: &Script, run: u64, delay: Duration) -> bool {
        let mut board = self.account.board();
        if board.runs != run {
            return false;
        }
        board.run = Run::Restarting {
            script: script.path.clone(),
            at: Instant::now() + delay,
        };
        board.log.push(
            Channel::Aqx,
            format!("restarting the script in {} s", delay.as_secs()),
        );
        true
    }

    fn abandon_restart(&self) {
        let mut board = self.account.board();
        if let Run::Restarting { script, .. } = &board.run {
            board.run = Run::Ended {
                script: script.clone(),
                how: Ended::Stopped(None),
            };
        }
    }

    fn ensure_online(&self, link: u64, login: bool) -> Option<(Handle, String)> {
        let server = {
            let mut board = self.account.board();
            if login {
                board.queued_logins -= 1;
            }
            if let Link::Session {
                session, server, ..
            } = &board.link
                && !closed(session)
            {
                return Some((session.clone(), server.clone()));
            }
            if board.links != link {
                return None;
            }
            board.link = Link::Connecting;
            board.stats = Stats::default();
            board.rep_from.clear();
            self.account.server_for(&board)
        };
        self.account.say(format!("logging in to {server}"));
        let (attempts, mut delay) = match self.login.relogin {
            Some(relogin) => (relogin.attempts.unwrap_or(u32::MAX).max(1), relogin.delay),
            None => (1, Duration::ZERO),
        };
        for attempt in 1..=attempts {
            if !self.hold(link, self.logins.reserve()) {
                return None;
            }
            let why = match self.connect(&server, &self.login.user, &self.login.pass) {
                Ok(session) => {
                    let world = session.snapshot();
                    self.account.board().rep_from = world
                        .factions
                        .iter()
                        .map(|f| (f.name.clone(), f.rep))
                        .collect();
                    return Some((session, server));
                }
                Err(Failure::Retry(why)) if attempt < attempts => why,
                Err(Failure::Retry(why) | Failure::Stop(why)) => return self.failed(link, why),
            };
            let until = Instant::now() + delay;
            {
                let mut board = self.account.board();
                if board.links != link {
                    board.link = Link::Offline { why: None };
                    return None;
                }
                board.log.push(
                    Channel::Aqx,
                    format!(
                        "couldn't log in: {why}; trying again in {} s (attempt {} of {attempts})",
                        delay.as_secs(),
                        attempt + 1
                    ),
                );
                board.link = Link::Waiting { why, until };
            }
            if !self.hold(link, until) {
                return None;
            }
            self.account.board().link = Link::Connecting;
            delay = delay.saturating_mul(2).min(LOGIN_RETRY_MAX);
        }
        None
    }

    fn hold(&self, link: u64, until: Instant) -> bool {
        let mut board = self.account.board();
        while board.links == link {
            let now = Instant::now();
            if now >= until {
                return true;
            }
            board = self
                .account
                .relinked
                .wait_timeout(board, until - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        board.link = Link::Offline { why: None };
        false
    }

    fn failed(&self, link: u64, why: String) -> Option<(Handle, String)> {
        let mut board = self.account.board();
        let cancelled = board.links != link;
        board.link = Link::Offline {
            why: (!cancelled).then(|| why.clone()),
        };
        board.runs += 1;
        board.returning = None;
        board.queue.retain(|q| !q.scheduled);
        if !cancelled {
            board
                .log
                .push(Channel::Aqx, format!("couldn't log in: {why}"));
        }
        None
    }

    fn connect(&self, server: &str, user: &str, pass: &str) -> Result<Handle, Failure> {
        let (session, events) = self.login.spawn(server, user, pass).map_err(|e| {
            let why = format!("{e:#}");
            match e.downcast_ref::<api::ApiError>() {
                Some(api::ApiError::Rejected(_)) => Failure::Stop(why),
                _ => Failure::Retry(why),
            }
        })?;
        self.attach(&session, server);
        if let Some(room) = self.account.room {
            session.set_room(Some(room));
        }
        session.set_locate(locator(Arc::clone(&self.fleet), server.to_owned()));
        let account = Arc::clone(&self.account);
        thread::spawn(move || {
            for event in events {
                account.board().record(&event);
            }
        });
        session.ready().wait().map_err(|e| match &e {
            ActionError::Closed(reason) if !reason.retryable() => Failure::Stop(e.to_string()),
            _ => Failure::Retry(e.to_string()),
        })?;
        Ok(session)
    }

    fn attach(&self, session: &Handle, server: &str) {
        let mut board = self.account.board();
        if board.session().is_some_and(|s| s.same_session(session)) {
            return;
        }
        board.link = Link::Session {
            session: session.clone(),
            server: server.to_owned(),
            since: Instant::now(),
        };
        board.session_link = board.links;
        board.ready_at = None;
        if let Some(recorder) = &board.recording {
            self.account.show_packets(recorder, session);
        }
    }

    fn run(self: &Arc<Self>, script: Script, run: u64, session: Handle, server: String) -> After {
        let cancel = Cancel::default();
        let shown = script.path.display().to_string();
        {
            let mut board = self.account.board();
            if board.runs != run {
                if matches!(board.run, Run::Starting { .. }) {
                    board.run = Run::Ended {
                        script: script.path.clone(),
                        how: Ended::Stopped(None),
                    };
                }
                return After::Hold;
            }
            board.last = Some(script.clone());
            board.status.clear();
            board.registered = Registered::default();
            board.progressed(Instant::now());
            board.run = Run::Running {
                script: script.path.clone(),
                cancel: cancel.clone(),
            };
        }
        self.account.say(format!("running {shown}"));
        let output = {
            let account = Arc::clone(&self.account);
            move |out: Output| account.board().script_output(out)
        };
        let job = Job::new(&script.path, &cancel, output);
        let loaded = job
            .load()
            .map_err(|e| (e.to_string(), true))
            .and_then(|loaded| {
                let args = loaded.parse_args(&script.args).map_err(|e| (e, false))?;
                Ok((loaded, args))
            });
        let (how, after) =
            match loaded {
                Err((why, true)) => (Ended::Failed(why), After::Retry),
                Err((why, false)) => (Ended::Failed(why), After::Failed),
                Ok((loaded, args)) => {
                    let relogin: Arc<dyn aqx_script::Account> = Arc::clone(self) as _;
                    let ran =
                        runner::drive(&job, loaded, &args, &relogin, session, server, |note| {
                            match note {
                                Note::Session(session) => {
                                    let server = {
                                        let board = self.account.board();
                                        match &board.link {
                                            Link::Session { server, .. } => server.clone(),
                                            _ => self.account.server_for(&board),
                                        }
                                    };
                                    self.attach(session, &server);
                                }
                                Note::Restarting => {
                                    self.account.board().registered = Registered::default();
                                    self.account.say("restarting the script")
                                }
                                Note::Reconnecting(_) => self
                                    .account
                                    .say("the script starts again once the account is back"),
                            }
                        });
                    self.attach(&ran.session, &ran.server);
                    if matches!(ran.outcome, Outcome::LoggedOut) {
                        self.account.board().switched = None;
                    }
                    let (how, after) = match ran.outcome {
                        Outcome::Finished => (Ended::Finished, After::Next),
                        Outcome::Stopped(reason) => (Ended::Stopped(reason), After::Next),
                        Outcome::Cancelled => (Ended::Stopped(None), After::Hold),
                        Outcome::LoggedOut => (
                            Ended::Stopped(Some("the script logged out".into())),
                            After::Hold,
                        ),
                        Outcome::Disconnected(why) => (Ended::Closed(why), After::Hold),
                        Outcome::Failed(why) => (Ended::Failed(why), After::Retry),
                        Outcome::Restart => unreachable!("handled by the runner"),
                    };
                    leave_combat(&ran.session);
                    (how, after)
                }
            };
        let (how, after) = match how {
            Ended::Failed(_) if cancel.is_cancelled() => (Ended::Stopped(None), After::Hold),
            how => (how, after),
        };
        match &how {
            Ended::Finished => self.account.say("the script finished"),
            Ended::Stopped(None) => self.account.say("the script stopped"),
            Ended::Stopped(Some(reason)) => {
                self.account.say(format!("the script stopped: {reason}"))
            }
            Ended::Failed(why) => self
                .account
                .board()
                .log
                .push(Channel::Script, format!("error: {why}")),
            Ended::Closed(why) => self.account.say(format!("the session closed: {why}")),
        }
        self.account.board().run = Run::Ended {
            script: script.path,
            how,
        };
        after
    }

    fn logout(&self) {
        let Some(session) = self.account.board().session().cloned() else {
            return;
        };
        if closed(&session) {
            return;
        }
        let closing = session.subscribe();
        session.logout();
        for event in closing {
            if matches!(event, Event::Phase(Phase::Closed { .. })) {
                break;
            }
        }
    }
}

impl aqx_script::Account for Linked {
    fn servers(&self) -> Result<Vec<Server>, String> {
        match &self.login.api {
            Some(host) => api::servers_on(host, &self.login.device),
            None => api::servers(&self.login.device),
        }
        .map_err(|e| e.to_string())
    }

    fn login(&self, server: &str) -> Result<Handle, String> {
        self.logins.wait();
        self.connect(server, &self.login.user, &self.login.pass)
            .map_err(Failure::into_reason)
    }

    fn login_as(&self, server: &str, username: &str, password: &str) -> Result<Handle, String> {
        self.logins.wait();
        self.connect(server, username, password)
            .map_err(Failure::into_reason)
    }

    fn gear(&self) -> BTreeMap<String, Gear> {
        self.login.gear.clone()
    }

    fn armies(&self) -> Option<(Armies, String)> {
        Some((self.armies.clone(), self.account.name.clone()))
    }
}

#[cfg(test)]
impl Fleet {
    pub(crate) fn of(accounts: Vec<Arc<Account>>) -> Fleet {
        Fleet {
            device: aqx_client::testing::device_id(),
            accounts: Arc::new(RwLock::new(accounts)),
            logins: Arc::new(Spacing::new(Duration::ZERO, Duration::ZERO)),
            armies: Armies::default(),
        }
    }
}

#[cfg(test)]
impl Account {
    pub(crate) fn detached(name: &str) -> Account {
        Account::queueing(name, None).0
    }

    pub(crate) fn detached_with(name: &str, script: Script) -> Account {
        Account::queueing(name, Some(script)).0
    }

    pub(crate) fn resuming(self) -> Account {
        Account {
            resume: true,
            ..self
        }
    }

    fn queueing(name: &str, script: Option<Script>) -> (Account, Receiver<Command>) {
        let (commands, inbox) = mpsc::channel();
        let account = Account {
            name: name.into(),
            user: name.into(),
            server: "Test".into(),
            script,
            auto_run: true,
            schedules: Vec::new(),
            relogin_every: None,
            restart_on_error: false,
            resume: false,
            room: None,
            stall_after: Duration::from_secs(300),
            on_stall: OnStall::Warn,
            gear: BTreeMap::new(),
            gearing: AtomicBool::new(false),
            commanded: AtomicBool::new(false),
            seen: Mutex::new(config::Account::for_tests(name)),
            board: Mutex::new(Board::default()),
            relinked: Condvar::new(),
            commands,
        };
        (account, inbox)
    }
}

#[cfg(test)]
mod tests {
    use aqx_client::testing::{Harness, Peer};
    use aqx_client::{MonMapId, NoticeKind, Options, Reconnect};

    use super::*;

    #[test]
    fn accounts_appended_to_the_config_join_once_by_name() {
        let config = |names: &[&str]| -> Vec<config::Account> {
            names
                .iter()
                .map(|name| config::Account::for_tests(name))
                .collect()
        };
        let fleet = Fleet::of(Vec::new());
        assert_eq!(fleet.add_new(config(&["player1"])), ["player1"]);
        assert_eq!(
            fleet.add_new(config(&["Player1", "player2"])),
            ["player2"],
            "a name already running is skipped"
        );
        let names: Vec<String> = fleet.accounts().iter().map(|a| a.name.clone()).collect();
        assert_eq!(
            names,
            ["player1", "player2"],
            "new accounts go last, so numbers stay put"
        );
    }

    fn farm() -> Script {
        Script {
            path: PathBuf::from("/srv/farm.ts"),
            args: Vec::new(),
        }
    }

    fn linked(account: Account) -> Arc<Linked> {
        Arc::new(Linked {
            account: Arc::new(account),
            fleet: Accounts::default(),
            logins: Arc::new(Spacing::new(Duration::ZERO, Duration::ZERO)),
            armies: Armies::default(),
            login: Login {
                device: aqx_client::testing::device_id(),
                user: "player1".into(),
                pass: "x".into(),
                client_version: None,
                relogin: None,
                api: None,
                record: None,
                gear: BTreeMap::new(),
            },
        })
    }

    fn take(linked: &Linked, inbox: &Receiver<Command>) -> Option<PathBuf> {
        match inbox.try_recv().expect("a queued command") {
            Command::Login { link } => {
                let mut board = linked.account.board();
                board.queued_logins -= 1;
                (board.links == link).then(|| PathBuf::from("login"))
            }
            Command::Run { script, run } => linked.take_run(&script, run).map(|_| script.path),
            Command::Logout => Some(PathBuf::from("logout")),
        }
    }

    #[test]
    fn a_running_script_without_progress_stalls_once_until_it_progresses() {
        let (hang_up_in, hang_up) = mpsc::channel::<()>();
        let options = Options {
            reconnect: Some(Reconnect::new("x".into(), Duration::from_secs(60))),
            ..Options::default()
        };
        let harness = Harness::start(options, move |listener| {
            let mut peer = Peer::accept(&listener);
            peer.serve_to_ready();
            let _ = hang_up.recv();
        });
        harness.session.ready().wait().unwrap();
        let (account, inbox) = Account::queueing("player1", Some(farm()));
        let account = Arc::new(Account {
            on_stall: OnStall::Restart,
            ..account
        });
        let fleet = Fleet::of(vec![Arc::clone(&account)]);
        let now = Instant::now();
        {
            let mut board = account.board();
            board.link = Link::Session {
                session: harness.session.clone(),
                server: "Test".into(),
                since: now,
            };
            board.run = Run::Running {
                script: PathBuf::from("/srv/farm.ts"),
                cancel: Cancel::default(),
            };
            board.last = Some(farm());
            board.last_progress = now - Duration::from_secs(299);
        }
        fleet.supervise(now);
        assert!(
            !account.board().stalled(),
            "under stall_after it isn't stalled"
        );
        fleet.supervise(now + Duration::from_secs(2));
        assert!(account.board().stalled());
        fleet.supervise(now + Duration::from_secs(3));
        let warned = account
            .board()
            .log
            .lines()
            .filter(|l| l.text.starts_with("warning: stalled"))
            .count();
        assert_eq!(warned, 1, "a stall warns once");
        assert!(
            matches!(inbox.try_recv(), Ok(Command::Run { .. })),
            "on_stall = restart reruns the script"
        );
        account.board().record(&Event::Killed {
            id: aqx_client::MonMapId(1),
            name: "Frogzard".into(),
            gold: 0,
            exp: 0,
        });
        assert!(!account.board().stalled(), "progress clears the stall");

        hang_up_in.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(harness.session.snapshot().phase, Phase::Reconnecting { .. }) {
            assert!(Instant::now() < deadline, "never started reconnecting");
            thread::sleep(Duration::from_millis(5));
        }
        fleet.supervise(Instant::now() + Duration::from_secs(3600));
        assert!(
            !account.board().stalled() && inbox.try_recv().is_err(),
            "time spent reconnecting isn't a stall"
        );
        harness.session.logout();
    }

    #[test]
    fn stall_recovery_stops_after_three_in_a_row_until_the_script_progresses() {
        let harness = Harness::start(Options::default(), |listener| {
            let mut peer = Peer::accept(&listener);
            peer.serve_to_ready();
            peer.expect_logout();
        });
        harness.session.ready().wait().unwrap();
        let (account, inbox) = Account::queueing("player1", Some(farm()));
        let account = Arc::new(Account {
            on_stall: OnStall::Restart,
            ..account
        });
        let fleet = Fleet::of(vec![Arc::clone(&account)]);
        account.board().link = Link::Session {
            session: harness.session.clone(),
            server: "Test".into(),
            since: Instant::now(),
        };
        let restarts_after = |progress: Event| {
            {
                let mut board = account.board();
                board.run = Run::Running {
                    script: PathBuf::from("/srv/farm.ts"),
                    cancel: Cancel::default(),
                };
                board.last = Some(farm());
                board.record(&progress);
            }
            fleet.supervise(Instant::now() + account.stall_after);
            matches!(inbox.try_recv(), Ok(Command::Run { .. }))
        };
        let joined = || Event::Joined {
            map: "battleon".into(),
            cell: "Enter".into(),
            pad: "Spawn".into(),
            players: 1,
        };
        assert!(restarts_after(joined()));
        assert!(restarts_after(joined()));
        assert!(restarts_after(joined()));
        assert!(
            !restarts_after(joined()),
            "a fourth stall in a row only warns"
        );
        assert!(
            restarts_after(Event::Hit {
                monster: aqx_client::MonMapId(1)
            }),
            "damage to a monster counts as progress"
        );
        harness.session.logout();
    }

    #[test]
    fn an_account_waiting_for_its_army_does_not_stall() {
        let harness = Harness::start(Options::default(), |listener| {
            let mut peer = Peer::accept(&listener);
            peer.serve_to_ready();
            peer.expect_logout();
        });
        harness.session.ready().wait().unwrap();
        let (account, _inbox) = Account::queueing("player1", Some(farm()));
        let account = Arc::new(account);
        let fleet = Fleet {
            armies: Armies::new(vec![aqx_script::ArmyConfig {
                name: "duo".into(),
                accounts: vec!["player1".into(), "player2".into()],
                room: None,
            }]),
            ..Fleet::of(vec![Arc::clone(&account)])
        };
        let now = Instant::now();
        {
            let mut board = account.board();
            board.link = Link::Session {
                session: harness.session.clone(),
                server: "Test".into(),
                since: now,
            };
            board.run = Run::Running {
                script: PathBuf::from("/srv/farm.ts"),
                cancel: Cancel::default(),
            };
            board.last_progress = now - Duration::from_secs(3600);
        }
        let member = fleet
            .armies
            .join("duo", "player1", Box::new(|_| {}))
            .unwrap();
        fleet.supervise(now);
        assert!(
            !account.board().stalled(),
            "waiting for the army isn't a stall"
        );
        drop(member);
        fleet.supervise(now + Duration::from_secs(301));
        assert!(
            account.board().stalled(),
            "the stall clock starts once it stops waiting"
        );
        harness.session.logout();
        harness.finish();
    }

    #[test]
    fn a_script_that_ends_itself_starts_the_next_in_the_queue_and_a_stop_holds_it() {
        let (hang_up_in, hang_up) = mpsc::channel::<()>();
        let harness = Harness::start(Options::default(), move |listener| {
            let mut peer = Peer::accept(&listener);
            peer.serve_to_ready();
            let _ = hang_up.recv();
        });
        harness.session.ready().wait().unwrap();
        let dir = std::env::temp_dir().join(format!("aqx-queue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = |name: &str, body: &str| {
            let path = dir.join(format!("{name}.ts"));
            std::fs::write(
                &path,
                format!(
                    r#"import {{ script, wait }} from "aqx";
                    export default function* () {{ script.log("{name}"); {body} }}"#
                ),
            )
            .unwrap();
            Script {
                path,
                args: Vec::new(),
            }
        };
        let finishes = script("finishes", "");
        let stops = script("stops", r#"script.stop("done");"#);
        let waits = script("waits", "yield* wait.ms(60_000);");
        let (account, inbox) = Account::queueing("player1", None);
        account.board().link = Link::Session {
            session: harness.session.clone(),
            server: "Test".into(),
            since: Instant::now(),
        };
        let linked = linked(account);
        let account = Arc::clone(&linked.account);
        thread::spawn(move || linked.work(&inbox));
        let until = |what: &str, done: &dyn Fn(&Board) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done(&account.board()) {
                assert!(Instant::now() < deadline, "never {what}");
                thread::sleep(Duration::from_millis(10));
            }
        };
        let running = |script: &Script| {
            let path = script.path.clone();
            move |board: &Board| matches!(&board.run, Run::Running { script, .. } if *script == path)
        };

        account.enqueue(stops.clone());
        account.enqueue(waits.clone());
        account.run(finishes);
        let ran = |board: &Board| -> Vec<String> {
            board
                .log
                .lines()
                .filter(|l| l.channel == Channel::Script)
                .map(|l| l.text.clone())
                .collect()
        };
        until("ran the queue", &|board| ran(board).len() == 3);
        assert_eq!(ran(&account.board()), ["finishes", "stops", "waits"]);
        assert!(running(&waits)(&account.board()));
        assert!(account.board().queue.is_empty());

        account.enqueue(stops);
        assert_eq!(account.stop(), Ok(()));
        until("stopped", &|board| matches!(board.run, Run::Ended { .. }));
        thread::sleep(Duration::from_millis(300));
        assert!(
            matches!(account.board().run, Run::Ended { .. }),
            "a stop doesn't start the next script"
        );
        assert_eq!(account.board().queue.len(), 1, "the queue keeps it");

        assert_eq!(account.next(), Ok(()));
        until("ran the next", &|board| {
            board.queue.is_empty() && matches!(board.run, Run::Ended { .. })
        });
        hang_up_in.send(()).unwrap();
        harness.session.logout();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn every_day(script: Script) -> Schedule {
        Schedule {
            at: jiff::civil::time(21, 0, 0, 0),
            days: crate::schedule::Days::EVERY,
            tz: Some(jiff::tz::TimeZone::UTC),
            script: Some(script),
            relogin: false,
        }
    }

    #[test]
    fn a_schedule_interrupts_the_script_runs_through_failures_and_resumes_it() {
        let (hang_up_in, hang_up) = mpsc::channel::<()>();
        let harness = Harness::start(Options::default(), move |listener| {
            let mut peer = Peer::accept(&listener);
            peer.serve_to_ready();
            let _ = hang_up.recv();
        });
        harness.session.ready().wait().unwrap();
        let dir = std::env::temp_dir().join(format!("aqx-schedule-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = |name: &str, body: &str| {
            let path = dir.join(format!("{name}.ts"));
            std::fs::write(
                &path,
                format!(
                    r#"import {{ script, wait }} from "aqx";
                    export default function* () {{ script.log("{name}"); {body} }}"#
                ),
            )
            .unwrap();
            Script {
                path,
                args: Vec::new(),
            }
        };
        let fails = script(
            "fails",
            r#"yield* wait.ms(1_000); throw new Error("boom");"#,
        );
        let finishes = script("finishes", "");
        let farms = script("farms", "yield* wait.ms(60_000);");
        let (mut account, inbox) = Account::queueing("player1", None);
        account.schedules = vec![every_day(fails), every_day(finishes)];
        account.restart_on_error = true;
        account.board().link = Link::Session {
            session: harness.session.clone(),
            server: "Test".into(),
            since: Instant::now(),
        };
        let linked = linked(account);
        let account = Arc::clone(&linked.account);
        thread::spawn(move || linked.work(&inbox));
        let until = |what: &str, done: &dyn Fn(&Board) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done(&account.board()) {
                assert!(Instant::now() < deadline, "never {what}");
                thread::sleep(Duration::from_millis(10));
            }
        };
        let ran = |board: &Board| -> Vec<String> {
            board
                .log
                .lines()
                .filter(|l| l.channel == Channel::Script)
                .map(|l| l.text.lines().next().unwrap_or_default().to_owned())
                .collect()
        };
        let farming = |board: &Board| matches!(&board.run, Run::Running { script, .. } if script.ends_with("farms.ts"));

        account.run(farms.clone());
        until("farmed", &|board| ran(board).len() == 1);
        let now = Timestamp::now();
        account.board().due = vec![Some(now), Some(now)];
        account.fire_due(now);
        until("started the scheduled script", &|board| {
            ran(board).len() == 2
        });
        assert_eq!(
            account.resumable(),
            Resume {
                name: "player1".into(),
                online: true,
                script: Some(farms.clone()),
                queue: Vec::new(),
            },
            "an interrupted session resumes the script the schedule stopped, not the schedule"
        );
        until("came back to the farm", &|board| {
            ran(board).len() == 5 && farming(board)
        });
        assert_eq!(
            ran(&account.board())[1..],
            ["fails", "error: Error: boom", "finishes", "farms"],
            "a failed scheduled script moves on without restarting"
        );
        let board = account.board();
        assert!(board.queue.is_empty());
        assert!(board.due.iter().all(|due| due.is_some_and(|at| at > now)));
        drop(board);

        account.pause().unwrap();
        account.board().due[0] = Some(now);
        account.fire_due(now);
        assert!(
            account.board().paused(),
            "a paused script isn't interrupted"
        );
        assert!(
            account
                .board()
                .log
                .lines()
                .any(|l| l.text.starts_with("schedule: skipped")),
            "the skip is logged"
        );
        hang_up_in.send(()).unwrap();
        harness.session.logout();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_schedule_logs_an_offline_account_in_and_back_out() {
        let daily = Script {
            path: PathBuf::from("/srv/daily.ts"),
            args: Vec::new(),
        };
        let (mut account, inbox) = Account::queueing("player1", Some(farm()));
        account.schedules = vec![every_day(daily.clone()), every_day(daily)];
        account.enqueue(farm());
        let now = Timestamp::now();
        let slept = now - jiff::SignedDuration::from_mins(2);
        account.board().due = vec![Some(slept), Some(slept)];
        account.fire_due(now);
        assert!(
            inbox.try_recv().is_err(),
            "a schedule slept through doesn't run late"
        );
        assert!(
            account
                .board()
                .due
                .iter()
                .all(|due| due.is_some_and(|at| at > now))
        );
        account.board().due = vec![Some(now), Some(now)];
        account.fire_due(now);
        assert!(
            !account.commanded(),
            "a scheduled login doesn't end the session when the account goes offline"
        );
        assert_eq!(
            account.resumable(),
            Resume {
                name: "player1".into(),
                online: false,
                script: None,
                queue: vec![farm()],
            },
            "an account a schedule logged in resumes offline with its own queue"
        );
        let linked = linked(account);
        let account = &linked.account;
        assert_eq!(take(&linked, &inbox), Some(PathBuf::from("login")));
        assert_eq!(take(&linked, &inbox), Some(PathBuf::from("/srv/daily.ts")));
        let run = account.board().runs;
        account.advance(run);
        assert_eq!(
            take(&linked, &inbox),
            Some(PathBuf::from("/srv/daily.ts")),
            "the second scheduled script runs next"
        );
        let run = account.board().runs;
        account.advance(run);
        assert_eq!(take(&linked, &inbox), Some(PathBuf::from("logout")));
        let queue = &account.board().queue;
        assert_eq!(
            (queue.len(), queue[0].scheduled),
            (1, false),
            "the queue waits for the next login"
        );
    }

    #[test]
    fn a_relogin_schedule_logs_out_and_back_in_before_the_scripts() {
        let (hang_up_in, hang_up) = mpsc::channel::<()>();
        let harness = Harness::start(Options::default(), move |listener| {
            let mut peer = Peer::accept(&listener);
            peer.serve_to_ready();
            let _ = hang_up.recv();
        });
        harness.session.ready().wait().unwrap();
        let daily = Script {
            path: PathBuf::from("/srv/daily.ts"),
            args: Vec::new(),
        };
        let relogin = Schedule {
            script: None,
            relogin: true,
            ..every_day(daily.clone())
        };
        let fire = |schedules: Vec<Schedule>, farming: bool| {
            let (mut account, inbox) = Account::queueing("player1", Some(farm()));
            account.schedules = schedules;
            {
                let mut board = account.board();
                board.link = Link::Session {
                    session: harness.session.clone(),
                    server: "Test".into(),
                    since: Instant::now(),
                };
                if farming {
                    board.run = Run::Running {
                        script: farm().path,
                        cancel: Cancel::default(),
                    };
                    board.last = Some(farm());
                }
                let now = Timestamp::now();
                board.due = vec![Some(now); account.schedules.len()];
                drop(board);
                account.fire_due(now);
            }
            let linked = linked(account);
            let taken: Vec<Option<PathBuf>> = inbox
                .try_iter()
                .collect::<Vec<_>>()
                .into_iter()
                .map(|command| match command {
                    Command::Login { .. } => Some(PathBuf::from("login")),
                    Command::Logout => Some(PathBuf::from("logout")),
                    Command::Run { script, run } => {
                        linked.take_run(&script, run).map(|_| script.path)
                    }
                })
                .collect();
            let queued: Vec<PathBuf> = linked
                .account
                .board()
                .queue
                .iter()
                .map(|q| q.script.path.clone())
                .collect();
            (taken, queued)
        };
        let some = |path: &str| Some(PathBuf::from(path));
        assert_eq!(
            fire(vec![relogin.clone()], true),
            (
                vec![some("logout"), some("login"), some("/srv/farm.ts")],
                vec![]
            ),
            "the running script starts again after the relogin"
        );
        assert_eq!(
            fire(vec![relogin.clone()], false),
            (vec![some("logout"), some("login")], vec![]),
            "an idle account stays idle"
        );
        assert_eq!(
            fire(vec![relogin, every_day(daily)], true),
            (
                vec![some("logout"), some("login"), some("/srv/daily.ts")],
                vec![PathBuf::from("/srv/farm.ts")]
            ),
            "the scheduled script runs after the relogin, then the interrupted one"
        );
        let (mut offline, inbox) = Account::queueing("player2", Some(farm()));
        offline.schedules = vec![Schedule {
            script: None,
            relogin: true,
            ..every_day(farm())
        }];
        let now = Timestamp::now();
        offline.board().due = vec![Some(now)];
        offline.fire_due(now);
        assert!(
            inbox.try_recv().is_err(),
            "an offline account has nothing to log back in"
        );
        hang_up_in.send(()).unwrap();
        harness.session.logout();
    }

    #[test]
    fn relogin_every_logs_out_and_back_in_once_the_account_was_online_that_long() {
        let (hang_up_in, hang_up) = mpsc::channel::<()>();
        let harness = Harness::start(Options::default(), move |listener| {
            let mut peer = Peer::accept(&listener);
            peer.serve_to_ready();
            let _ = hang_up.recv();
        });
        harness.session.ready().wait().unwrap();
        let every = Duration::from_secs(4 * 3600);
        let since = Instant::now();
        let tick = |online: Duration, farming: bool, act: &dyn Fn(&Account)| {
            let (mut account, inbox) = Account::queueing("player1", Some(farm()));
            account.relogin_every = Some(every);
            {
                let mut board = account.board();
                board.link = Link::Session {
                    session: harness.session.clone(),
                    server: "Test".into(),
                    since,
                };
                board.ready_at = Some(since);
                if farming {
                    board.run = Run::Running {
                        script: farm().path,
                        cancel: Cancel::default(),
                    };
                    board.last = Some(farm());
                }
            }
            act(&account);
            account.relogin_if_due(since + online);
            account.relogin_if_due(since + online);
            let linked = linked(account);
            inbox
                .try_iter()
                .collect::<Vec<_>>()
                .into_iter()
                .map(|command| match command {
                    Command::Login { .. } => Some(PathBuf::from("login")),
                    Command::Logout => Some(PathBuf::from("logout")),
                    Command::Run { script, run } => {
                        linked.take_run(&script, run).map(|_| script.path)
                    }
                })
                .collect::<Vec<_>>()
        };
        let some = |path: &str| Some(PathBuf::from(path));
        let nothing = &|_: &Account| {};
        assert_eq!(
            tick(every - Duration::from_secs(1), true, nothing),
            vec![],
            "an account online for less than relogin_every stays on"
        );
        assert_eq!(
            tick(every, true, nothing),
            vec![some("logout"), some("login"), some("/srv/farm.ts")],
            "the running script starts again after the relogin, and a second tick waits for it"
        );
        assert_eq!(
            tick(every, false, nothing),
            vec![some("logout"), some("login")],
            "an idle account stays idle"
        );
        assert_eq!(
            tick(every, true, &|account| account.stop().unwrap()),
            vec![],
            "a stopped script doesn't start again"
        );
        assert_eq!(
            tick(every, true, &|account| {
                account.board().record(&Event::Phase(Phase::Handshaking));
            }),
            vec![],
            "a reconnecting session waits until it's ready again"
        );
        assert_eq!(
            tick(every, false, &|account| account.logout().unwrap()),
            vec![some("logout")],
            "a logout isn't followed by a login"
        );
        hang_up_in.send(()).unwrap();
        harness.session.logout();
    }

    #[test]
    fn upcoming_names_every_schedule_due_first() {
        let at = |path: &str| {
            every_day(Script {
                path: PathBuf::from(path),
                args: Vec::new(),
            })
        };
        let (mut account, _inbox) = Account::queueing("player1", None);
        account.schedules = vec![at("/srv/later.ts"), at("/srv/mine.ts"), at("/srv/daily.ts")];
        assert_eq!(account.upcoming(&account.board()), None);
        let now = Timestamp::now();
        let later = now + jiff::SignedDuration::from_hours(1);
        account.board().due = vec![Some(later), Some(now), Some(now)];
        assert_eq!(
            account.upcoming(&account.board()),
            Some((vec!["/srv/mine.ts".into(), "/srv/daily.ts".into()], now))
        );
    }

    #[test]
    fn a_failed_scheduled_login_drops_the_scheduled_scripts() {
        let daily = Script {
            path: PathBuf::from("/srv/daily.ts"),
            args: Vec::new(),
        };
        let (mut account, _inbox) = Account::queueing("player1", None);
        account.schedules = vec![every_day(daily.clone()), every_day(daily)];
        account.enqueue(farm());
        let now = Timestamp::now();
        account.board().due = vec![Some(now), Some(now)];
        account.fire_due(now);
        let linked = linked(account);
        let link = linked.account.board().links;
        linked.failed(link, "the server is down".into());
        let queued: Vec<PathBuf> = linked
            .account
            .board()
            .queue
            .iter()
            .map(|q| q.script.path.clone())
            .collect();
        assert_eq!(
            queued,
            [PathBuf::from("/srv/farm.ts")],
            "a later login doesn't run the missed schedule"
        );
    }

    #[test]
    fn the_queue_reorders_and_edits_items_by_id() {
        let account = Account::detached("player1");
        let script = |name: &str| Script {
            path: PathBuf::from(format!("/srv/{name}.ts")),
            args: Vec::new(),
        };
        for name in ["a", "b", "c"] {
            account.enqueue(script(name));
        }
        let order = || -> Vec<(u64, String)> {
            account
                .board()
                .queue
                .iter()
                .map(|q| (q.id, q.script.path.display().to_string()))
                .collect()
        };
        assert_eq!(account.move_queued(3, 0), Ok(()));
        assert_eq!(
            account.move_queued(1, 99),
            Ok(()),
            "past the end moves it last"
        );
        assert_eq!(account.unqueue(2), Ok(()));
        assert_eq!(
            order(),
            [(3, "/srv/c.ts".to_owned()), (1, "/srv/a.ts".to_owned())]
        );
        assert_eq!(
            account.unqueue(2),
            Err("that script already left the queue")
        );
        let args = vec![("Options:Fast".to_owned(), "true".to_owned())];
        assert_eq!(account.set_queued_args(1, args.clone()), Ok(()));
        assert_eq!(account.board().queue[1].script.args, args);
        account.enqueue(script("d"));
        assert_eq!(
            account.board().queue.back().map(|q| q.id),
            Some(4),
            "ids aren't reused"
        );
        assert_eq!(account.clear_queue(), Ok(()));
        assert_eq!(account.clear_queue(), Err("the queue is empty"));
        assert_eq!(account.next(), Err("the queue is empty"));
    }

    #[test]
    fn a_restarted_session_gets_each_queue_back() {
        let (account, _inbox) = Account::queueing("player1", None);
        account.login().unwrap();
        let daily = Script {
            path: PathBuf::from("/srv/daily.ts"),
            args: vec![("count".into(), "3".into())],
        };
        account.enqueue(daily.clone());
        let offline = Account::detached("player2");
        offline.enqueue(daily.clone());
        let fleet = Fleet::of(vec![
            Arc::new(account),
            Arc::new(offline),
            Arc::new(Account::detached("player3")),
        ]);
        assert_eq!(
            fleet.resumable(),
            [
                Resume {
                    name: "player1".into(),
                    online: true,
                    script: None,
                    queue: vec![daily.clone()],
                },
                Resume {
                    name: "player2".into(),
                    online: false,
                    script: None,
                    queue: vec![daily],
                }
            ],
            "an offline account comes back only for its queue"
        );
        let before: Vec<Resume> = serde_json::from_str(r#"[["player1", null]]"#).unwrap();
        assert_eq!(
            before,
            [Resume {
                name: "player1".into(),
                online: true,
                script: None,
                queue: Vec::new(),
            }],
            "an older session's reply still reads"
        );
    }

    #[test]
    fn next_runs_the_head_of_the_queue() {
        let (account, inbox) = Account::queueing("player1", Some(farm()));
        account.enqueue(Script {
            path: PathBuf::from("/srv/daily.ts"),
            args: Vec::new(),
        });
        assert_eq!(account.next(), Ok(()));
        let linked = linked(account);
        assert_eq!(take(&linked, &inbox), Some(PathBuf::from("/srv/daily.ts")));
        assert!(linked.account.board().queue.is_empty());
    }

    #[test]
    fn relogin_logs_out_then_back_in_and_reruns_the_script() {
        let (account, inbox) = Account::queueing("player1", Some(farm()));
        let fleet = Fleet::of(Vec::new());
        assert!(fleet.idle() && !fleet.commanded());
        account.relogin();
        assert!(
            account.commanded() && !account.idle(),
            "a queued login keeps the session going"
        );
        let linked = linked(account);
        let taken: Vec<Option<PathBuf>> = (0..3).map(|_| take(&linked, &inbox)).collect();
        assert_eq!(
            taken,
            [
                Some("logout".into()),
                Some("login".into()),
                Some("/srv/farm.ts".into())
            ]
        );
    }

    #[test]
    fn a_switched_server_holds_until_a_logout() {
        let (account, inbox) = Account::queueing("player1", Some(farm()));
        assert_eq!(account.switch("Twilly".into()), Ok(()));
        let linked = linked(account);
        let taken: Vec<Option<PathBuf>> = (0..3).map(|_| take(&linked, &inbox)).collect();
        assert_eq!(
            taken,
            [
                Some("logout".into()),
                Some("login".into()),
                Some("/srv/farm.ts".into())
            ],
            "a switch logs out, back in, and reruns the script"
        );
        let account = &linked.account;
        let login_server = || account.server_for(&account.board());
        assert_eq!(login_server(), "Twilly");
        account.relogin();
        assert_eq!(login_server(), "Twilly", "a relogin keeps it");
        let _ = account.logout();
        assert_eq!(login_server(), "Test");
    }

    #[test]
    fn stop_drops_queued_runs_but_keeps_the_login() {
        let (account, inbox) = Account::queueing("player1", Some(farm()));
        assert_eq!(account.login(), Ok(()));
        assert_eq!(
            account.login(),
            Err("already logging in"),
            "a second press doesn't queue the script twice"
        );
        assert_eq!(
            account.stop(),
            Ok(()),
            "stopping a queued run did something"
        );
        let linked = linked(account);
        assert_eq!(
            take(&linked, &inbox),
            Some(PathBuf::from("login")),
            "the login still happens"
        );
        assert_eq!(take(&linked, &inbox), None, "the configured script doesn't");
        assert_eq!(linked.account.stop(), Err("no script is running"));
    }

    #[test]
    fn auto_run_off_logs_in_without_the_configured_script() {
        let (account, inbox) = Account::queueing("player1", Some(farm()));
        let account = Account {
            auto_run: false,
            ..account
        };
        assert_eq!(account.login(), Ok(()));
        account.relogin();
        let linked = linked(account);
        assert_eq!(take(&linked, &inbox), Some(PathBuf::from("login")));
        assert_eq!(take(&linked, &inbox), Some(PathBuf::from("logout")));
        assert_eq!(take(&linked, &inbox), Some(PathBuf::from("login")));
        assert!(
            inbox.try_recv().is_err(),
            "neither a login nor a relogin of an idle account queues the configured script"
        );
        assert_eq!(linked.account.restart(), Ok(()), "restart still runs it");
        assert_eq!(take(&linked, &inbox), Some(farm().path));
    }

    #[test]
    fn login_only_skips_the_configured_script() {
        let (account, inbox) = Account::queueing("player1", Some(farm()));
        assert_eq!(account.login_only(), Ok(()));
        let linked = linked(account);
        assert_eq!(take(&linked, &inbox), Some(PathBuf::from("login")));
        assert!(
            inbox.try_recv().is_err(),
            "the configured script isn't queued"
        );
    }

    #[test]
    fn a_new_run_supersedes_one_still_queued() {
        let (account, inbox) = Account::queueing("player1", Some(farm()));
        account.login().unwrap();
        assert_eq!(
            account.resumable().script,
            Some(farm()),
            "a run waiting on its login resumes as that run"
        );
        let other = Script {
            path: PathBuf::from("/srv/other.ts"),
            args: Vec::new(),
        };
        account.run(other.clone());
        account.run(other.clone());
        let linked = linked(account);
        let taken: Vec<Option<PathBuf>> = (0..4).map(|_| take(&linked, &inbox)).collect();
        assert_eq!(
            taken,
            [
                Some("login".into()),
                None,
                None,
                Some("/srv/other.ts".into())
            ],
            "only the newest run starts, once"
        );
        assert!(matches!(linked.account.board().run, Run::Starting { .. }));
        assert_eq!(
            linked.account.resumable().script,
            Some(other),
            "a run still logging in resumes as that run"
        );
    }

    #[test]
    fn logout_cancels_a_queued_login_and_says_so() {
        let (account, inbox) = Account::queueing("player1", None);
        assert_eq!(account.logout(), Err("already offline"));
        let _ = inbox.try_recv();
        account.login().unwrap();
        assert_eq!(account.logout(), Ok(()));
        let linked = linked(account);
        assert_eq!(take(&linked, &inbox), None, "the login is dropped");
        assert_eq!(take(&linked, &inbox), Some(PathBuf::from("logout")));
    }

    #[test]
    fn a_logout_while_waiting_for_a_login_slot_cancels_the_login() {
        let slot = Duration::from_secs(5);
        let (account, _inbox) = Account::queueing("player1", None);
        account.login().unwrap();
        let link = account.board().links;
        let logins = Arc::new(Spacing::new(slot, Duration::ZERO));
        let reserved = logins.reserve();
        let api = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = format!("http://{}", api.local_addr().unwrap());
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        {
            let requests = Arc::clone(&requests);
            thread::spawn(move || {
                for stream in api.incoming() {
                    requests.fetch_add(1, Ordering::SeqCst);
                    drop(stream);
                }
            });
        }
        let linked = Arc::new(Linked {
            account: Arc::new(account),
            fleet: Accounts::default(),
            logins,
            armies: Armies::default(),
            login: Login {
                device: aqx_client::testing::device_id(),
                user: "player1".into(),
                pass: "x".into(),
                client_version: None,
                relogin: None,
                api: Some(host),
                record: None,
                gear: BTreeMap::new(),
            },
        });
        let waiting = {
            let linked = Arc::clone(&linked);
            thread::spawn(move || linked.ensure_online(link, true).is_none())
        };
        while !matches!(linked.account.board().link, Link::Connecting) {
            assert!(reserved.elapsed() < slot, "the login never started waiting");
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(Duration::from_millis(100));
        let asked = Instant::now();
        assert_eq!(linked.account.logout(), Ok(()));
        assert!(waiting.join().unwrap(), "the login is cancelled");
        assert_eq!(
            requests.load(Ordering::SeqCst),
            0,
            "no login request goes out"
        );
        assert!(
            asked.elapsed() < Duration::from_secs(1),
            "{:?}",
            asked.elapsed()
        );
        assert!(matches!(
            linked.account.board().link,
            Link::Offline { why: None }
        ));
    }

    #[test]
    fn stopping_during_a_restart_wait_ends_it() {
        let (account, _inbox) = Account::queueing("player1", None);
        account.board().run = Run::Restarting {
            script: PathBuf::from("/srv/farm.ts"),
            at: Instant::now() + Duration::from_secs(10),
        };
        assert_eq!(account.stop(), Ok(()));
        assert!(matches!(
            account.board().run,
            Run::Ended {
                how: Ended::Stopped(None),
                ..
            }
        ));
    }

    #[test]
    fn only_a_running_typescript_script_pauses() {
        let account = Account::detached("player1");
        assert_eq!(account.pause(), Err("no script is running"));
        let cancel = Cancel::default();
        account.board().run = Run::Running {
            script: PathBuf::from("/srv/farm.ts"),
            cancel: cancel.clone(),
        };
        assert_eq!(account.pause(), Ok(()));
        assert!(cancel.is_paused() && account.board().paused());
        assert_eq!(account.pause(), Err("already paused"));
        assert_eq!(account.resume(), Ok(()));
        assert_eq!(account.resume(), Err("not paused"));
        account.board().run = Run::Running {
            script: PathBuf::from("/srv/Farm.CS"),
            cancel: Cancel::default(),
        };
        assert_eq!(account.pause(), Err("Skua scripts can't pause"));
    }

    #[test]
    fn a_repeated_status_stays_out_of_the_log() {
        let mut board = Board::default();
        for text in [
            "going to player2",
            "going to player2",
            "with player2 in r3",
            "going to player2",
        ] {
            board.script_output(Output::Status(text.into()));
        }
        board.script_output(Output::Log {
            level: Level::Warn,
            text: "low hp".into(),
        });
        let logged: Vec<&str> = board.log.lines().map(|l| l.text.as_str()).collect();
        assert_eq!(
            logged,
            [
                "status: going to player2",
                "status: with player2 in r3",
                "status: going to player2",
                "warning: low hp"
            ]
        );
        assert_eq!(board.status, "going to player2");
    }

    #[test]
    fn a_config_change_to_a_running_account_is_noted_once() {
        let fleet = Fleet::of(vec![Arc::new(Account::detached("player1"))]);
        let path = Path::new("/srv/aqx.toml");
        let unchanged = config::Account::for_tests("player1");
        fleet.refresh(vec![unchanged.clone()], path);
        let noted = |fleet: &Fleet| {
            fleet.accounts()[0]
                .board()
                .log
                .lines()
                .filter(|l| l.text.contains("applies once the session restarts"))
                .count()
        };
        assert_eq!(noted(&fleet), 0, "an unchanged account says nothing");
        let changed = config::Account {
            auto_start: true,
            ..unchanged
        };
        fleet.refresh(vec![changed.clone()], path);
        fleet.refresh(vec![changed, config::Account::for_tests("player2")], path);
        assert_eq!(noted(&fleet), 1, "a change is noted once");
        assert_eq!(fleet.accounts().len(), 2, "a new name still joins");
    }

    #[test]
    fn logins_started_together_go_out_a_gap_apart() {
        let gap = Duration::from_millis(60);
        let logins = Arc::new(Spacing::new(gap, Duration::from_millis(20)));
        let begun = Instant::now();
        let mut started: Vec<Duration> = (0..3)
            .map(|_| {
                let logins = Arc::clone(&logins);
                thread::spawn(move || {
                    logins.wait();
                    begun.elapsed()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        started.sort();
        assert!(
            started[0] < gap,
            "the first login waits for nothing: {started:?}"
        );
        assert!(started[1] >= gap && started[2] >= gap * 2, "{started:?}");
    }

    #[test]
    fn restarts_back_off_and_reset_after_a_long_run() {
        let mut backoff = Backoff::default();
        let quick = Duration::from_secs(1);
        let waits: Vec<u64> = (0..7).map(|_| backoff.after(quick).as_secs()).collect();
        assert_eq!(waits, [10, 20, 40, 80, 160, 300, 300]);
        assert_eq!(
            backoff.after(RESTART_MAX).as_secs(),
            10,
            "a run that lasted starts over"
        );
        assert_eq!(backoff.after(quick).as_secs(), 20);
    }

    #[test]
    fn noise_doesnt_push_out_older_lines() {
        let mut log = Log::default();
        for i in 0..10 {
            log.push(Channel::Script, format!("script {i}"));
        }
        for _ in 0..LOG_LINES + 500 {
            log.push(Channel::Script, "spam".into());
        }
        assert_eq!(log.since(0).last().unwrap().text, "spam");
        log.repeats_since_ms -= REPEATS_EVERY_MS;
        log.push(Channel::Script, "spam".into());
        assert_eq!(
            log.since(0).last().unwrap().text,
            "repeated 1499 more times: spam",
            "a run that never pauses still shows its count"
        );
        log.repeated_at_ms -= REPEATS_EVERY_MS;
        log.push(Channel::Script, "spam".into());
        log.repeated_at_ms -= REPEATS_EVERY_MS;
        let next = log.next;
        let flushed: Vec<String> = log.since(next).map(|l| l.text.clone()).collect();
        assert_eq!(
            flushed,
            ["repeated 1 more time: spam"],
            "a reader sees the count once the repeats go quiet"
        );
        log.push(Channel::Aqx, "the script stopped".into());
        let texts: Vec<&str> = log.lines().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts[8..],
            [
                "script 8",
                "script 9",
                "spam",
                "repeated 1499 more times: spam",
                "repeated 1 more time: spam",
                "repeated 1 more time: spam",
                "the script stopped"
            ],
            "a repeated line doesn't push out the lines before it, and a pause ends its count"
        );
        for i in 0..LOG_LINES + 500 {
            log.push(Channel::Game, format!("game {i}"));
        }
        let lines: Vec<&Line> = log.lines().collect();
        let script = lines
            .iter()
            .filter(|l| l.channel == Channel::Script)
            .count();
        let game: Vec<&&Line> = lines
            .iter()
            .filter(|l| l.channel == Channel::Game)
            .collect();
        assert_eq!(script, 14, "a noisy channel doesn't push out a quiet one");
        assert_eq!(game.len(), LOG_LINES);
        assert_eq!(game[0].text, "game 500");
        assert_eq!(log.since(log.next - 2).count(), 2);
    }

    #[test]
    fn a_recording_started_mid_session_follows_the_account_to_its_next_session_until_stopped() {
        let serve = || {
            let (say, says) = mpsc::channel::<String>();
            let harness = Harness::start(Options::default(), move |listener| {
                let mut peer = Peer::accept(&listener);
                peer.serve_to_ready();
                for text in says {
                    peer.send(&text);
                }
            });
            harness.session.ready().wait().unwrap();
            (harness, say)
        };
        let recorded = |path: &Path, text: &str| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if std::fs::read_to_string(path).is_ok_and(|lines| lines.contains(text)) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "{text} never reached {}",
                    path.display()
                );
                thread::sleep(Duration::from_millis(5));
            }
        };
        let dir = std::env::temp_dir().join(format!("aqx-fleet-record-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (first, second) = (dir.join("first.jsonl"), dir.join("second.jsonl"));
        let linked = linked(Account::detached("player1"));
        let account = &linked.account;
        assert_eq!(
            account.record(Some(first.clone())),
            Err("log in first".into())
        );
        assert!(!first.exists(), "refusing to record makes no file");

        let (old, say_old) = serve();
        linked.attach(&old.session, "Test");
        account.record(Some(first.clone())).unwrap();
        assert_eq!(
            account.record(Some(second.clone())),
            Err(format!("already recording to {}", first.display()))
        );
        say_old
            .send("%xt%server%-1%before the relogin%".into())
            .unwrap();
        recorded(&first, "before the relogin");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !account.board().log.lines().any(|l| {
            l.channel == Channel::Received && l.text == "%xt%server%-1%before the relogin%"
        }) {
            assert!(
                Instant::now() < deadline,
                "the packet never reached the log"
            );
            thread::sleep(Duration::from_millis(5));
        }

        let (new, say_new) = serve();
        linked.attach(&new.session, "Test");
        say_new
            .send("%xt%server%-1%after the relogin%".into())
            .unwrap();
        recorded(&first, "after the relogin");

        account.stop_recording().unwrap();
        assert_eq!(account.stop_recording(), Err("not recording"));
        account.record(Some(second.clone())).unwrap();
        say_new
            .send("%xt%server%-1%after stopping%".into())
            .unwrap();
        recorded(&second, "after stopping");

        let lines = std::fs::read_to_string(&first).unwrap();
        assert!(
            !lines.contains("after stopping"),
            "stopping ends the recording"
        );
        assert!(
            !lines.contains("You joined"),
            "the recording starts when asked, not at login"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_board_counts_what_happens_and_logs_it_under_its_channel() {
        let mut board = Board::default();
        for event in [
            Event::Killed {
                id: MonMapId(1),
                name: "Mosquito".into(),
                gold: 10,
                exp: 5,
            },
            Event::Died,
            Event::Ready {
                level: 50,
                gold: 1200,
                items: 2,
            },
            Event::Ready {
                level: 50,
                gold: 9999,
                items: 2,
            },
            Event::Notice {
                kind: NoticeKind::Server,
                text: "Profanity filter On.".into(),
            },
            Event::Notice {
                kind: NoticeKind::Warning,
                text: "You are being sent back to town.".into(),
            },
            Event::Chat {
                channel: "zone".into(),
                sender: "player2".into(),
                text: "hi".into(),
            },
            Event::Whisper {
                sender: "player2".into(),
                text: "psst".into(),
            },
        ] {
            board.record(&event);
        }
        assert_eq!(
            (board.stats.kills, board.stats.deaths, board.stats.gold_from),
            (1, 1, Some(1200))
        );
        let logged: Vec<(Channel, &str)> = board
            .log
            .lines()
            .map(|l| (l.channel, l.text.as_str()))
            .collect();
        assert_eq!(
            logged,
            [
                (Channel::Game, "killed Mosquito, +10 gold, +5 xp"),
                (Channel::Game, "died"),
                (Channel::Aqx, "ready: level 50, 1200 gold, 2 items"),
                (Channel::Aqx, "ready: level 50, 9999 gold, 2 items"),
                (Channel::Server, "Profanity filter On."),
                (Channel::Server, "warning: You are being sent back to town."),
                (Channel::Chat, "[zone] player2: hi"),
                (Channel::Chat, "[whisper] player2: psst"),
            ]
        );
    }
}
