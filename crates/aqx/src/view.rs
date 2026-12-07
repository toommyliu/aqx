use std::cmp::Reverse;
use std::time::{Duration, Instant};

use aqx_client::{CombatState, Disconnect, Item, ItemId, Load, Me, Phase, Pool, Readiness, World};

use aqx_script::Registered;
use serde::{Deserialize, Serialize};

use crate::fleet::{Account, Board, Ended, Link, Queued, Run, Stats};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shown {
    pub name: String,
    pub user: String,
    pub state: State,
    pub server: String,
    pub script: Option<String>,
    pub args: Option<Vec<(String, String)>>,
    pub status: String,
    pub registered: Option<Registered>,
    pub up: Option<Duration>,
    pub stats: Stats,
    pub gold_gained: Option<i64>,
    pub game: Option<Game>,
    pub recording: Option<String>,
    pub queue: Vec<Queued>,
    pub next: Option<Next>,
    pub gear: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Next {
    pub scripts: Vec<String>,
    pub at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Connecting,
    LoggingIn,
    Joining,
    Loading,
}

impl State {
    pub fn word(&self) -> &'static str {
        match self {
            State::Offline { .. } => "offline",
            State::Busy(step) => step.label(),
            State::Reconnecting(_) => "reconnecting",
            State::Online => "online",
            State::Running => "running",
            State::Paused => "paused",
            State::Stalled => "stalled",
        }
    }
}

impl Step {
    pub fn label(self) -> &'static str {
        match self {
            Step::Connecting => "connecting",
            Step::LoggingIn => "logging in",
            Step::Joining => "joining",
            Step::Loading => "loading",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Offline { why: Option<String> },
    Busy(Step),
    Reconnecting(String),
    Online,
    Running,
    Paused,
    Stalled,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Game {
    pub area: String,
    pub cell: String,
    pub pad: String,
    pub hp: u32,
    pub max_hp: u32,
    pub mp: u32,
    pub max_mp: u32,
    pub dead: bool,
    pub away: bool,
    pub member: bool,
    pub class: String,
    pub class_rank: u32,
    pub level: u32,
    pub exp: u64,
    pub exp_to_level: u64,
    pub gold: u64,
    pub coins: u64,
    pub skills: Vec<SkillState>,
    pub auras: Vec<Aura>,
    pub target: Option<Target>,
    pub players: Vec<Player>,
    pub drops: Vec<Stack>,
    pub quests: Vec<QuestProgress>,
    pub factions: Vec<Standing>,
    pub temp: Vec<Stack>,
    pub inventory: Vec<Stack>,
    pub bag_used: u32,
    pub misc_used: u32,
    pub bag_slots: u32,
    pub bank: Option<Vec<Stack>>,
    pub bank_used: u32,
    pub bank_slots: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkillState {
    pub name: String,
    pub ready: f32,
    pub left_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Aura {
    pub name: String,
    pub stacks: u32,
    pub description: String,
    pub timer: Option<AuraTimer>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuraTimer {
    pub duration_ms: u32,
    pub left_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub id: i64,
    pub name: String,
    pub hp: u32,
    pub max_hp: u32,
    pub auras: Vec<Aura>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Player {
    pub name: String,
    pub level: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stack {
    #[serde(with = "item_id")]
    pub id: ItemId,
    pub name: String,
    pub qty: u32,
    pub max: u32,
    pub equipped: bool,
    pub rank: Option<u32>,
    pub category: ItemCategory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemCategory {
    Classes,
    Weapons,
    Armor,
    Helms,
    Capes,
    Pets,
    Accessories,
    Items,
    Consumables,
    Enhancements,
    Other,
}

impl ItemCategory {
    fn of(kind: &str, link: &str) -> Self {
        match kind {
            "Class" => Self::Classes,
            "Sword" | "Axe" | "Gauntlet" | "Dagger" | "HandGun" | "Rifle" | "Gun" | "Whip"
            | "Bow" | "Mace" | "Polearm" | "Staff" | "Wand" => Self::Weapons,
            "Armor" => Self::Armor,
            "Helm" => Self::Helms,
            "Cape" => Self::Capes,
            "Pet" => Self::Pets,
            "Misc" | "Earring" | "Amulet" | "Necklace" | "Belt" | "Ring" => Self::Accessories,
            "Item"
                if ["potion", "elixir", "tonic", "scroll"]
                    .iter()
                    .any(|name| link.eq_ignore_ascii_case(name)) =>
            {
                Self::Consumables
            }
            "Note" | "Resource" | "Item" | "Quest Item" | "ServerUse" => Self::Items,
            "Enhancement" => Self::Enhancements,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestProgress {
    pub id: i64,
    pub name: String,
    pub items: Vec<TurnIn>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnIn {
    pub name: String,
    pub have: u32,
    pub need: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standing {
    pub name: String,
    pub rank: u32,
    pub rep: u32,
    pub next: Option<u32>,
    pub gained: bool,
}

impl Shown {
    pub fn of(account: &Account, full: bool, now: Instant) -> Shown {
        let board = account.board();
        let (state, server, up, world) = match &board.link {
            Link::Offline { why } => (
                State::Offline { why: why.clone() },
                String::new(),
                None,
                None,
            ),
            Link::Connecting => (State::Busy(Step::LoggingIn), String::new(), None, None),
            Link::Waiting { why, until } => (
                State::Reconnecting(format!(
                    "in {} s: {why}",
                    until.saturating_duration_since(now).as_secs()
                )),
                String::new(),
                None,
                None,
            ),
            Link::Session {
                session,
                server,
                since,
            } => {
                let world = session.snapshot();
                let state = state(
                    &world.phase,
                    board.running(),
                    board.paused(),
                    board.stalled(),
                );
                let up = matches!(
                    state,
                    State::Online | State::Running | State::Paused | State::Stalled
                )
                .then(|| now.saturating_duration_since(*since));
                (state, server.clone(), up, Some(world))
            }
        };
        let online = matches!(
            state,
            State::Online | State::Running | State::Paused | State::Stalled
        );
        let path = match &board.run {
            Run::Idle => None,
            Run::Starting { script }
            | Run::Running { script, .. }
            | Run::Restarting { script, .. }
            | Run::Ended { script, .. } => Some(script),
        };
        let script = path.map(|p| p.display().to_string());
        let args = board
            .last
            .as_ref()
            .filter(|last| Some(&last.path) == path)
            .filter(|_| !matches!(board.run, Run::Starting { .. }))
            .map(|last| last.args.clone());
        let status = match &board.run {
            Run::Starting { .. } => "starting".into(),
            Run::Running { .. } => board.status.clone(),
            Run::Restarting { at, .. } => format!(
                "restarting in {} s",
                at.saturating_duration_since(now).as_secs()
            ),
            Run::Ended {
                how: Ended::Finished,
                ..
            } => "finished".into(),
            Run::Ended {
                how: Ended::Stopped(_),
                ..
            } => "stopped".into(),
            Run::Ended {
                how: Ended::Failed(why),
                ..
            } => format!("failed: {why}"),
            Run::Ended {
                how: Ended::Closed(_),
                ..
            } => "the session closed".into(),
            Run::Idle => String::new(),
        };
        let game = world
            .as_deref()
            .filter(|_| online)
            .and_then(|w| game(w, &board, full, now));
        let gold_gained = match (&game, board.stats.gold_from) {
            (Some(g), Some(from)) => Some(g.gold as i64 - from as i64),
            _ => None,
        };
        Shown {
            name: account.name.clone(),
            user: account.user.clone(),
            state,
            server,
            script,
            args,
            status,
            registered: matches!(board.run, Run::Running { .. }).then(|| board.registered.clone()),
            up,
            stats: board.stats,
            gold_gained,
            game,
            recording: board
                .recording
                .as_ref()
                .map(|r| r.path().display().to_string()),
            queue: board.queue.iter().cloned().collect(),
            next: account.upcoming(&board).map(|(scripts, at)| Next {
                scripts,
                at_ms: at.as_millisecond(),
            }),
            gear: account.gear_sets().map(str::to_owned).collect(),
        }
    }
}

fn state(phase: &Phase, running: bool, paused: bool, stalled: bool) -> State {
    match phase {
        Phase::Connecting { .. } => State::Busy(Step::Connecting),
        Phase::Handshaking | Phase::LoggingIn => State::Busy(Step::LoggingIn),
        Phase::Loading { step } => State::Busy(match step {
            Load::Joining => Step::Joining,
            Load::Character | Load::Inventory => Step::Loading,
        }),
        Phase::Ready if paused => State::Paused,
        Phase::Ready if stalled => State::Stalled,
        Phase::Ready if running => State::Running,
        Phase::Ready => State::Online,
        Phase::Reconnecting {
            reason, wait_ms, ..
        } => State::Reconnecting(format!(
            "in {} s: {reason}",
            Duration::from_millis(*wait_ms).as_secs()
        )),
        Phase::Closed {
            reason: Disconnect::LoggedOut,
        } => State::Offline { why: None },
        Phase::Closed { reason } => State::Offline {
            why: Some(reason.to_string()),
        },
    }
}

fn game(world: &World, board: &Board, full: bool, now: Instant) -> Option<Game> {
    let me = world.me.as_ref()?;
    let mut game = summary(world, me, now);
    if full {
        lists(world, me, board, &mut game);
    }
    Some(game)
}

fn summary(world: &World, me: &Me, now: Instant) -> Game {
    let room = world.room.as_ref();
    let used = |pool| world.inventory.iter().filter(|i| i.pool() == pool).count() as u32;
    Game {
        area: room.map(|r| r.name.clone()).unwrap_or_default(),
        cell: room.map(|r| r.cell.clone()).unwrap_or_default(),
        pad: room.map(|r| r.pad.clone()).unwrap_or_default(),
        hp: me.hp,
        max_hp: me.max_hp,
        mp: me.mp,
        max_mp: me.max_mp,
        dead: me.state == CombatState::Dead,
        away: me.away,
        member: me.member,
        class: me.class_name.clone(),
        class_rank: me.class_rank(),
        level: me.level,
        exp: me.exp,
        exp_to_level: me.exp_to_level,
        gold: me.gold,
        coins: me.coins,
        skills: me
            .skills
            .iter()
            .filter(|s| s.slot.starts_with('a') && s.slot != "aa")
            .map(|s| {
                let (ready, left) = cooling(world.readiness.get(&s.slot), me.cooldown(s), now);
                SkillState {
                    name: s.name.clone(),
                    ready,
                    left_ms: u32::try_from(left.as_millis()).unwrap_or(u32::MAX),
                }
            })
            .collect(),
        auras: auras(&me.auras, now),
        target: world.target.and_then(|id| {
            let m = room?.monsters.iter().find(|m| m.id == id)?;
            Some(Target {
                id: m.id.0,
                name: m.name.clone(),
                hp: m.hp,
                max_hp: m.max_hp,
                auras: auras(&m.auras, now),
            })
        }),
        bag_used: used(Pool::Bag),
        misc_used: used(Pool::Misc),
        bag_slots: me.bag_slots,
        bank_used: me.bank_count,
        bank_slots: me.bank_slots,
        ..Game::default()
    }
}

fn auras(auras: &aqx_client::Auras, now: Instant) -> Vec<Aura> {
    auras
        .hud
        .iter()
        .filter(|a| {
            a.expires.is_none_or(|expires| {
                now.saturating_duration_since(expires) <= Duration::from_secs(10)
            })
        })
        .map(|a| Aura {
            name: a.name.clone(),
            stacks: a.stacks,
            description: a.description.clone(),
            timer: a.expires.and_then(|expires| {
                let duration = Duration::try_from_secs_f64(a.duration).ok()?;
                if duration.is_zero() {
                    return None;
                }
                let left = expires.saturating_duration_since(now);
                Some(AuraTimer {
                    duration_ms: u32::try_from(duration.as_millis())
                        .unwrap_or(u32::MAX)
                        .max(1),
                    left_ms: u32::try_from(left.as_millis()).unwrap_or(u32::MAX),
                })
            }),
        })
        .collect()
}

fn cooling(readiness: Option<&Readiness>, full: Duration, now: Instant) -> (f32, Duration) {
    match readiness {
        Some(Readiness::At(at)) if !full.is_zero() => {
            let left = at.saturating_duration_since(now);
            (
                (1.0 - left.as_secs_f32() / full.as_secs_f32()).clamp(0.0, 1.0),
                left,
            )
        }
        Some(Readiness::Ready | Readiness::At(_)) | None => (1.0, Duration::ZERO),
        Some(_) => (0.0, Duration::ZERO),
    }
}

fn lists(world: &World, me: &Me, board: &Board, game: &mut Game) {
    let latest_first = |mut stacks: Vec<Stack>| {
        stacks.sort_by_key(|s| Reverse(board.touched.get(&s.id).copied()));
        stacks
    };
    let held = |id: ItemId| {
        world
            .inventory
            .iter()
            .find(|i| i.id == id)
            .map(|i| i.qty)
            .or_else(|| world.temp.iter().find(|i| i.id == id).map(|i| i.qty))
            .unwrap_or(0)
    };
    let item = |i: &Item| Stack {
        id: i.id,
        name: i.name.clone(),
        qty: i.qty,
        max: i.max_stack,
        equipped: i.equipped,
        rank: i.class_rank(),
        category: ItemCategory::of(&i.kind, &i.link),
    };
    if let Some(room) = &world.room {
        game.players = room
            .players
            .iter()
            .filter(|p| p.eid != me.id && p.cell.as_deref() == Some(room.cell.as_str()))
            .map(|p| Player {
                name: p.name.clone(),
                level: p.level,
            })
            .collect();
    }
    game.drops = latest_first(
        world
            .drops
            .iter()
            .map(|d| Stack {
                id: d.id,
                name: d.name.clone(),
                qty: d.qty,
                max: d.max_stack,
                equipped: false,
                rank: None,
                category: ItemCategory::of(&d.kind, &d.link),
            })
            .collect(),
    );
    game.quests = world
        .accepted_quests
        .iter()
        .filter_map(|id| world.quests.get(id))
        .map(|q| QuestProgress {
            id: q.id.0,
            name: q.name.clone(),
            items: q
                .turn_in
                .iter()
                .map(|n| TurnIn {
                    name: n.name.clone(),
                    have: held(n.id),
                    need: n.qty,
                })
                .collect(),
        })
        .collect();
    game.factions = world
        .factions
        .iter()
        .map(|f| Standing {
            name: f.name.clone(),
            rank: f.rank,
            rep: f.rank_progress,
            next: f.rank_progress_max,
            gained: board
                .rep_from
                .get(&f.name)
                .is_some_and(|&from| f.rep > from),
        })
        .collect();
    game.factions
        .sort_by(|a, b| b.gained.cmp(&a.gained).then_with(|| a.name.cmp(&b.name)));
    game.temp = latest_first(
        world
            .temp
            .iter()
            .map(|t| Stack {
                id: t.id,
                name: t.name.clone(),
                qty: t.qty,
                max: t.max_stack,
                equipped: false,
                rank: None,
                category: ItemCategory::Items,
            })
            .collect(),
    );
    game.inventory = latest_first(world.inventory.iter().map(item).collect());
    game.inventory.sort_by_key(|s| !s.equipped);
    game.bank = world
        .bank
        .as_ref()
        .map(|bank| latest_first(bank.iter().map(item).collect()));
}

pub fn time_of_day(at_ms: u64) -> String {
    let secs = (at_ms / 1000) as libc::time_t;
    let ms = at_ms % 1000;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut local) }.is_null() {
        let day = at_ms / 1000 % 86_400;
        return format!(
            "{:02}:{:02}:{:02}.{ms:03}",
            day / 3600,
            day % 3600 / 60,
            day % 60
        );
    }
    format!(
        "{:02}:{:02}:{:02}.{ms:03}",
        local.tm_hour, local.tm_min, local.tm_sec
    )
}

mod item_id {
    use aqx_client::ItemId;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(id: &ItemId, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_i64(id.0)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ItemId, D::Error> {
        i64::deserialize(d).map(ItemId)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use aqx_client::testing::{Harness, Peer, json_message};
    use aqx_client::{Event, Options};
    use aqx_protocol::packet;
    use serde_json::json;

    use super::*;
    use crate::config::Script;

    #[test]
    fn inventory_categories_group_equipment_and_separate_consumables() {
        for kind in [
            "Sword", "Axe", "Gauntlet", "Dagger", "HandGun", "Rifle", "Gun", "Whip", "Bow", "Mace",
            "Polearm", "Staff", "Wand",
        ] {
            assert_eq!(ItemCategory::of(kind, ""), ItemCategory::Weapons);
        }
        for kind in ["Misc", "Earring", "Amulet", "Necklace", "Belt", "Ring"] {
            assert_eq!(ItemCategory::of(kind, ""), ItemCategory::Accessories);
        }
        for link in ["potion", "Elixir", "TONIC", "scroll"] {
            assert_eq!(ItemCategory::of("Item", link), ItemCategory::Consumables);
        }
        for (kind, category) in [
            ("Class", ItemCategory::Classes),
            ("Armor", ItemCategory::Armor),
            ("Helm", ItemCategory::Helms),
            ("Cape", ItemCategory::Capes),
            ("Pet", ItemCategory::Pets),
            ("Note", ItemCategory::Items),
            ("Resource", ItemCategory::Items),
            ("Item", ItemCategory::Items),
            ("Quest Item", ItemCategory::Items),
            ("ServerUse", ItemCategory::Items),
            ("Enhancement", ItemCategory::Enhancements),
            ("Unknown", ItemCategory::Other),
        ] {
            assert_eq!(ItemCategory::of(kind, ""), category);
        }
        assert_eq!(ItemCategory::of("Sword", "potion"), ItemCategory::Weapons);
    }

    #[test]
    fn a_cooling_skill_fills_over_its_whole_cooldown() {
        let now = Instant::now();
        let secs = Duration::from_secs;
        assert_eq!(
            cooling(Some(&Readiness::At(now + secs(6))), secs(8), now),
            (0.25, secs(6)),
            "a slowed skill fills from the start of its longer cooldown"
        );
        assert_eq!(
            cooling(Some(&Readiness::At(now + secs(2))), secs(1), now),
            (0.0, secs(2)),
            "the global cooldown can outlast a short one"
        );
        assert_eq!(
            cooling(Some(&Readiness::NoMana), secs(4), now),
            (0.0, Duration::ZERO)
        );
        assert_eq!(cooling(None, secs(4), now), (1.0, Duration::ZERO));
    }

    #[test]
    fn combat_details_follow_hud_timers_stacks_and_target_switches() {
        let (send, receive) = std::sync::mpsc::channel::<Vec<serde_json::Value>>();
        let harness = Harness::start(Options::default(), move |listener| {
            let mut peer = Peer::accept(&listener);
            peer.serve_to_ready();
            peer.join_farm();
            for (step, messages) in receive.iter().enumerate() {
                for message in messages {
                    peer.send(&json_message(message));
                }
                peer.send(&json_message(json!({
                    "cmd": "acceptQuest", "QuestID": step + 1, "bSuccess": 1,
                })));
            }
            peer.expect_logout();
        });
        let snapshot = |messages| {
            send.send(messages).unwrap();
            loop {
                if matches!(harness.events.recv().unwrap(), Event::QuestAccepted { .. }) {
                    return (*harness.session.snapshot()).clone();
                }
            }
        };
        let mut world = snapshot(vec![json!({
            "cmd": "ct", "a": [
                {"cmd": "aura+", "cInf": "p:7", "tInf": "p:7", "auras": [
                    {"nam": "Timed", "desc": "An active effect", "dur": 20, "t": "s", "isNew": true},
                    {"nam": "Untimed", "dur": 20, "t": "x", "isNew": true},
                ]},
                {"cmd": "aura+", "cInf": "p:8", "tInf": "p:7", "auras": [
                    {"nam": "Timed", "dur": 20, "t": "s", "stk": 2, "isNew": true},
                ]},
                {"cmd": "aura+", "tInf": "m:1", "auras": [
                    {"nam": "Mark", "dur": 8, "t": "s", "isNew": true},
                ]},
                {"cmd": "aura++", "tInf": "m:2", "auras": [
                    {"nam": "Ward", "isNew": true},
                ]},
            ],
        })]);
        let board = Board::default();
        let end = world.me.as_ref().unwrap().auras.hud[0].expires.unwrap();
        world.target = Some(aqx_client::MonMapId(1));
        let first = summary(
            &world,
            world.me.as_ref().unwrap(),
            end - Duration::from_secs(5),
        );
        assert_eq!(first.auras.len(), 2);
        assert_eq!(first.auras[0].stacks, 2);
        assert_eq!(first.auras[0].description, "An active effect");
        assert_eq!(
            first.auras[0].timer,
            Some(AuraTimer {
                duration_ms: 20000,
                left_ms: 5000
            })
        );
        assert_eq!(first.auras[1].timer, None);
        assert_eq!(first.target.as_ref().unwrap().auras[0].name, "Mark");
        let elapsed = game(&world, &board, false, end + Duration::from_secs(1)).unwrap();
        assert_eq!(
            elapsed.auras[0].timer,
            Some(AuraTimer {
                duration_ms: 20000,
                left_ms: 0
            })
        );
        let stale = game(&world, &board, false, end + Duration::from_secs(11)).unwrap();
        assert_eq!(stale.auras.len(), 1);
        assert_eq!(stale.auras[0].name, "Untimed");

        world = snapshot(vec![json!({
            "cmd": "ct", "a": [
                {"cmd": "aura+", "cInf": "p:7", "tInf": "p:7", "auras": [
                    {"nam": "Timed", "dur": 10, "t": "s", "stk": 5},
                ]},
                {"cmd": "aura=", "tInf": "p:7", "auras": [{"nam": "Untimed", "stk": 7}]},
                {"cmd": "aura-", "tInf": "m:1", "aura": {"nam": "Mark", "stk": 3, "dur": 4}},
            ],
        })]);
        let me = world.me.as_ref().unwrap();
        let end = me.auras.hud[0].expires.unwrap();
        let now = end - Duration::from_secs(10);
        world.target = Some(aqx_client::MonMapId(1));
        let refreshed = game(&world, &board, true, now).unwrap();
        assert_eq!(refreshed.auras[0].stacks, 5);
        assert_eq!(
            refreshed.auras[0].timer,
            Some(AuraTimer {
                duration_ms: 20000,
                left_ms: 10000
            })
        );
        assert_eq!(refreshed.auras[1].stacks, 7);
        assert_eq!(refreshed.target.as_ref().unwrap().auras[0].stacks, 3);
        world.target = Some(aqx_client::MonMapId(2));
        let switched = game(&world, &board, false, now).unwrap().target.unwrap();
        assert_eq!(switched.id, 2);
        assert_eq!(switched.name, refreshed.target.unwrap().name);
        assert_eq!(switched.auras[0].name, "Ward");
        assert_eq!(switched.auras[0].timer, None);
        world.target = None;
        assert_eq!(game(&world, &board, false, now).unwrap().target, None);

        world = snapshot(vec![
            json!({"cmd": "aura-", "tInf": "p:7", "aura": {"nam": "Timed"}}),
            json!({"cmd": "clearAuras"}),
            json!({"cmd": "ct", "m": {"1": {"intHP": 0, "intState": 0}}}),
        ]);
        world.target = Some(aqx_client::MonMapId(1));
        let cleared = game(&world, &board, false, Instant::now()).unwrap();
        assert!(cleared.auras.is_empty());
        assert!(cleared.target.unwrap().auras.is_empty());
        drop(send);
        harness.session.logout();
        harness.finish();
    }

    #[test]
    fn an_online_account_shows_where_it_is_and_what_it_holds() {
        let harness = Harness::start(Options::default(), |listener| {
            let mut peer = Peer::accept(&listener);
            peer.serve_to_ready();
            for (id, name) in [(300, "Treeant Branch"), (301, "Bone Dust")] {
                peer.send(&json_message(json!({"cmd": "dropItem", "items": {
                    id.to_string(): {"ItemID": id, "sName": name, "iQty": 1, "iStk": 50, "sType": "Item", "sES": "None"},
                }})));
            }
            peer.send(&json_message(json!({
                "cmd": "addGoldExp", "intGold": 0, "intExp": 0, "iRep": 2600, "FactionID": 46, "typ": "q",
            })));
            peer.send(&json_message(json!({"cmd": "getQuests", "quests": {"30": {
                "QuestID": 30, "sName": "Potion Run",
                "turnin": [{"ItemID": 101, "iQty": 3}, {"ItemID": 900, "iQty": 10}],
                "oItems": {
                    "101": {"ItemID": 101, "sName": "Health Potion"},
                    "900": {"ItemID": 900, "sName": "Frog Leg"},
                },
            }}})));
            peer.send(&json_message(
                json!({"cmd": "acceptQuest", "QuestID": 30, "bSuccess": 1}),
            ));
            peer.join_farm();
            peer.expect(&packet::logout());
        });
        let account = Account::detached("player1");
        {
            let mut board = account.board();
            board.link = Link::Session {
                session: harness.session.clone(),
                server: "Test".into(),
                since: Instant::now(),
            };
            board.rep_from = HashMap::from([("Good".to_owned(), 1000)]);
            board.run = Run::Ended {
                script: PathBuf::from("/srv/farm.ts"),
                how: Ended::Finished,
            };
            board.last = Some(Script {
                path: PathBuf::from("/srv/farm.ts"),
                args: vec![("monster".into(), "Frogzard".into())],
            });
        }
        for event in harness.events.iter() {
            account.board().record(&event);
            if matches!(&event, Event::Joined { map, .. } if map == "farm-1") {
                break;
            }
        }

        let shown = Shown::of(&account, true, Instant::now());
        assert_eq!(shown.state, State::Online);
        assert_eq!(
            (shown.script.as_deref(), shown.args.as_deref()),
            (
                Some("/srv/farm.ts"),
                Some([("monster".to_owned(), "Frogzard".to_owned())].as_slice())
            ),
            "the shown script carries the args it last ran with"
        );
        assert_eq!((shown.stats.drops, shown.gold_gained), (2, Some(0)));
        let game = shown.game.expect("an online account has a game");
        assert_eq!((game.exp, game.exp_to_level), (400, 2000));
        assert_eq!(
            (game.area.as_str(), game.cell.as_str(), game.pad.as_str()),
            ("farm-1", "Enter", "Spawn")
        );
        assert_eq!(
            (game.hp, game.max_hp, game.level, game.bag_slots),
            (1000, 1000, 50, 2)
        );
        assert_eq!(game.coins, 30);
        let names = |stacks: &[Stack]| stacks.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        assert_eq!(
            names(&game.drops),
            ["Bone Dust", "Treeant Branch"],
            "the newest drop comes first"
        );
        assert_eq!(
            names(&game.inventory),
            ["Default Sword", "Health Potion"],
            "equipped items lead"
        );
        assert_eq!(
            game.inventory
                .iter()
                .map(|item| item.category)
                .collect::<Vec<_>>(),
            [ItemCategory::Weapons, ItemCategory::Items]
        );
        let turn_in: Vec<_> = game.quests[0]
            .items
            .iter()
            .map(|i| (i.name.as_str(), i.have, i.need))
            .collect();
        assert_eq!(
            turn_in,
            [("Health Potion", 5, 3), ("Frog Leg", 0, 10)],
            "each turn-in item shows what is held against what the quest asks for"
        );
        let good = &game.factions[0];
        assert_eq!((good.name.as_str(), good.gained), ("Good", true));

        let summary = Shown::of(&account, false, Instant::now()).game.unwrap();
        assert!(
            summary.drops.is_empty() && summary.inventory.is_empty(),
            "only the selected account builds its lists"
        );
        assert_eq!(summary.hp, 1000);
        assert_eq!((summary.exp, summary.exp_to_level), (400, 2000));

        account.board().run = Run::Starting {
            script: PathBuf::from("/srv/farm.ts"),
        };
        assert_eq!(
            Shown::of(&account, false, Instant::now()).args,
            None,
            "a starting run may have new args, so the last run's aren't shown"
        );

        harness.session.logout();
        harness.finish();
    }
}
