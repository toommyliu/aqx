use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aqx_client::Gear;
use aqx_script::ArmyConfig;
use jiff::tz::TimeZone;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};

use crate::schedule::{self, Days, Schedule};

pub const FILE_NAME: &str = "aqx.toml";
const SERVER: &str = "Server to join, as aqx servers lists it. Required here or on each account.";
const CLIENT_VERSION: &str =
    "Log in with exactly this client version instead of the server's minimum.";
const AUTO_START: &str =
    "Log the account in when a session starts without naming accounts. Defaults to true.";
const AUTO_RUN: &str = "Start the account's script each time it logs in. Defaults to true.";
const AUTO_RELOGIN: &str =
    "Log back in after a lost connection or a kick, then start the script again. Defaults to true.";
const RELOGIN_DELAY: &str = "How long to wait before the first try to log back in, like \"5s\". The wait doubles after each failed try, up to 5 minutes, and is never shorter than a kick's lockout. At least 4s. Defaults to 5s.";
const RELOGIN_ATTEMPTS: &str =
    "How many failed tries in a row before the account goes offline. No limit unless set.";
const RELOGIN_EVERY: &str = "Log out and back in each time the account has been online this long, like \"4h\". A running script starts again after. At least 5m. Off unless set.";
const RESTART_ON_ERROR: &str = "Run the script again when it throws, after 10 seconds, doubling up to 5 minutes. Defaults to false.";
const RESUME: &str = "After aqx down, ctrl+c or a crash, the next session brings back the script and queue the account had, in place of auto_start and script. Defaults to false.";
const ROOM: &str = "Room number to join; scripts read it as settings.room.";
const STALL_AFTER: &str = "How long a running script can go without progress before the account counts as stalled, like \"90s\", \"5m\" or \"1h\". Defaults to 15m.";
const ON_STALL: &str = "What happens when the account stalls. After 3 restarts or relogins in a row without progress, aqx only warns until the script progresses again. Defaults to relogin.";
const KEEP_ALIVE: &str =
    "Keep the session running while every account is offline, until aqx down. Defaults to false.";
const ARGS: &str = "Arguments for the script. Values are strings, numbers or booleans.";
const GEAR: &str = "Gear sets by name. An account's set replaces the pieces it names in the [defaults] set of the same name and keeps the rest.";
const STALL_AFTER_DEFAULT: Duration = Duration::from_secs(900);
pub const RELOGIN_DELAY_DEFAULT: Duration = Duration::from_secs(5);
pub const RELOGIN_DELAY_MIN: Duration = Duration::from_secs(4);
const RELOGIN_EVERY_MIN: Duration = Duration::from_secs(300);

#[derive(Deserialize, JsonSchema, Debug, Default)]
#[serde(deny_unknown_fields)]
#[schemars(title = "aqx.toml")]
pub struct Config {
    #[serde(default)]
    #[schemars(description = KEEP_ALIVE)]
    pub keep_alive: bool,
    #[serde(default)]
    #[schemars(
        description = "Prevent idle system sleep while the session runs. Defaults to false."
    )]
    pub keep_awake: bool,
    #[serde(default)]
    #[schemars(
        description = "Settings for every account. An [[account]] can override each one except client_version."
    )]
    pub defaults: Settings,
    #[serde(default, rename = "account")]
    #[schemars(description = "One account to log in.")]
    pub accounts: Vec<AccountConfig>,
    #[serde(default)]
    #[schemars(description = "Settings for the Skua script library.")]
    pub skua: SkuaConfig,
    #[serde(default, rename = "army")]
    #[schemars(description = "Accounts whose scripts step together after army.join.")]
    pub armies: Vec<ArmyTable>,
}

#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct ArmyTable {
    #[schemars(description = "What scripts pass to army.join.")]
    name: String,
    #[schemars(
        description = "The accounts in the army, by name. Their order sets each member's number."
    )]
    accounts: Vec<String>,
    #[schemars(description = "Room number scripts read from the joined army.")]
    room: Option<u32>,
}

#[derive(Deserialize, JsonSchema, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct SkuaConfig {
    #[serde(default)]
    #[schemars(
        description = "What a session does with the Skua script library when it starts. Defaults to off."
    )]
    pub update: SkuaUpdate,
}

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SkuaUpdate {
    #[default]
    #[schemars(description = "Never contact GitHub on its own.")]
    Off,
    #[schemars(description = "Ask GitHub whether the library changed, and say so in the web UI.")]
    Check,
    #[schemars(description = "Download the library when it changed upstream.")]
    Auto,
}

#[derive(Deserialize, JsonSchema, Debug, Default, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[schemars(description = SERVER)]
    pub server: Option<String>,
    #[schemars(description = CLIENT_VERSION)]
    pub client_version: Option<String>,
    #[schemars(description = AUTO_START)]
    pub auto_start: Option<bool>,
    #[schemars(description = AUTO_RUN)]
    pub auto_run: Option<bool>,
    #[schemars(description = AUTO_RELOGIN)]
    pub auto_relogin: Option<bool>,
    #[serde(default, deserialize_with = "duration")]
    #[schemars(description = RELOGIN_DELAY, schema_with = "duration_schema")]
    pub relogin_delay: Option<Duration>,
    #[schemars(description = RELOGIN_ATTEMPTS)]
    pub relogin_attempts: Option<u32>,
    #[serde(default, deserialize_with = "duration")]
    #[schemars(description = RELOGIN_EVERY, schema_with = "duration_schema")]
    pub relogin_every: Option<Duration>,
    #[schemars(description = RESTART_ON_ERROR)]
    pub restart_on_error: Option<bool>,
    #[schemars(description = RESUME)]
    pub resume: Option<bool>,
    #[schemars(description = ROOM)]
    pub room: Option<u32>,
    #[serde(default, deserialize_with = "duration")]
    #[schemars(description = STALL_AFTER, schema_with = "duration_schema")]
    pub stall_after: Option<Duration>,
    #[schemars(description = ON_STALL)]
    pub on_stall: Option<OnStall>,
    #[serde(default)]
    #[schemars(description = GEAR)]
    pub gear: BTreeMap<String, GearConfig>,
}

#[derive(Deserialize, JsonSchema, Debug, Default, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GearConfig {
    #[schemars(description = "Class to equip first.")]
    class: Option<String>,
    #[schemars(description = "Weapon to equip.")]
    weapon: Option<String>,
    #[schemars(description = "Helm to equip.")]
    helm: Option<String>,
    #[schemars(description = "Armor to equip.")]
    armor: Option<String>,
    #[schemars(description = "Cape to equip.")]
    cape: Option<String>,
    #[schemars(description = "Pet to equip.")]
    pet: Option<String>,
    #[schemars(description = "Item to leave in the consumable slot, equipped last.")]
    consumable: Option<String>,
    #[serde(rename = "use")]
    #[schemars(description = "Items to use once while gearing up, like elixirs and potions.")]
    use_items: Option<Vec<String>>,
}

impl GearConfig {
    fn or(&self, defaults: Option<&GearConfig>) -> Gear {
        let empty = GearConfig::default();
        let defaults = defaults.unwrap_or(&empty);
        let pick = |own: &Option<String>, default: &Option<String>| {
            own.clone().or_else(|| default.clone())
        };
        Gear {
            class: pick(&self.class, &defaults.class),
            weapon: pick(&self.weapon, &defaults.weapon),
            helm: pick(&self.helm, &defaults.helm),
            armor: pick(&self.armor, &defaults.armor),
            cape: pick(&self.cape, &defaults.cape),
            pet: pick(&self.pet, &defaults.pet),
            consumable: pick(&self.consumable, &defaults.consumable),
            use_items: self
                .use_items
                .clone()
                .or_else(|| defaults.use_items.clone())
                .unwrap_or_default(),
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum OnStall {
    #[schemars(description = "Log a warning and keep going.")]
    Warn,
    #[schemars(description = "Restart the script.")]
    Restart,
    #[default]
    #[schemars(description = "Log out, log back in and start the script again.")]
    Relogin,
}

impl Settings {
    fn or(self, defaults: &Settings) -> Settings {
        Settings {
            server: self.server.or_else(|| defaults.server.clone()),
            client_version: self
                .client_version
                .or_else(|| defaults.client_version.clone()),
            auto_start: self.auto_start.or(defaults.auto_start),
            auto_run: self.auto_run.or(defaults.auto_run),
            auto_relogin: self.auto_relogin.or(defaults.auto_relogin),
            relogin_delay: self.relogin_delay.or(defaults.relogin_delay),
            relogin_attempts: self.relogin_attempts.or(defaults.relogin_attempts),
            relogin_every: self.relogin_every.or(defaults.relogin_every),
            restart_on_error: self.restart_on_error.or(defaults.restart_on_error),
            resume: self.resume.or(defaults.resume),
            room: self.room.or(defaults.room),
            stall_after: self.stall_after.or(defaults.stall_after),
            on_stall: self.on_stall.or(defaults.on_stall),
            gear: self.gear,
        }
    }

    fn gear_sets(&self, defaults: &Settings) -> BTreeMap<String, Gear> {
        let names = defaults.gear.keys().chain(self.gear.keys());
        names
            .map(|name| {
                let own = self.gear.get(name).cloned().unwrap_or_default();
                (name.clone(), own.or(defaults.gear.get(name)))
            })
            .collect()
    }
}

#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct AccountConfig {
    #[schemars(description = "What aqx calls the account. Defaults to user.")]
    name: Option<String>,
    #[schemars(description = "Account username.")]
    pub user: String,
    #[schemars(description = "Account password.")]
    #[serde(deserialize_with = "password")]
    pub password: String,
    #[schemars(
        description = "Script to run each time the account logs in, relative to this file."
    )]
    script: Option<PathBuf>,
    #[serde(default)]
    #[schemars(description = ARGS, schema_with = "args_schema")]
    args: toml::Table,
    #[serde(default)]
    #[schemars(
        description = "Scripts to run at set times. aqx stops the running script, runs these, then starts it again. An offline account logs in for them and logs out after."
    )]
    schedule: Vec<ScheduleConfig>,
    #[schemars(description = SERVER)]
    server: Option<String>,
    #[schemars(description = AUTO_START)]
    auto_start: Option<bool>,
    #[schemars(description = AUTO_RUN)]
    auto_run: Option<bool>,
    #[schemars(description = AUTO_RELOGIN)]
    auto_relogin: Option<bool>,
    #[serde(default, deserialize_with = "duration")]
    #[schemars(description = RELOGIN_DELAY, schema_with = "duration_schema")]
    relogin_delay: Option<Duration>,
    #[schemars(description = RELOGIN_ATTEMPTS)]
    relogin_attempts: Option<u32>,
    #[serde(default, deserialize_with = "duration")]
    #[schemars(description = RELOGIN_EVERY, schema_with = "duration_schema")]
    relogin_every: Option<Duration>,
    #[schemars(description = RESTART_ON_ERROR)]
    restart_on_error: Option<bool>,
    #[schemars(description = RESUME)]
    resume: Option<bool>,
    #[schemars(description = ROOM)]
    room: Option<u32>,
    #[serde(default, deserialize_with = "duration")]
    #[schemars(description = STALL_AFTER, schema_with = "duration_schema")]
    stall_after: Option<Duration>,
    #[schemars(description = ON_STALL)]
    on_stall: Option<OnStall>,
    #[serde(default)]
    #[schemars(description = GEAR)]
    gear: BTreeMap<String, GearConfig>,
}

#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct ScheduleConfig {
    #[schemars(
        description = "Time of day to run the script, like \"21:00\" or \"9pm\".",
        schema_with = "time_schema"
    )]
    at: String,
    #[serde(default)]
    #[schemars(
        description = "Days to run on, like [\"fri\"] or [\"saturday\", \"sunday\"]. Every day unless set."
    )]
    days: Option<Vec<String>>,
    #[schemars(
        description = "Time zone for at, like \"America/New_York\". Defaults to this machine's time zone."
    )]
    tz: Option<String>,
    #[schemars(description = "Script to run, relative to this file. Optional when relogin is on.")]
    script: Option<PathBuf>,
    #[serde(default)]
    #[schemars(
        description = "Log out and back in first. Without a script, the script that was running starts again. Defaults to false."
    )]
    relogin: bool,
    #[serde(default)]
    #[schemars(description = ARGS, schema_with = "args_schema")]
    args: toml::Table,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relogin {
    pub delay: Duration,
    pub attempts: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    pub user: String,
    pub password: String,
    pub server: String,
    pub client_version: Option<String>,
    pub auto_start: bool,
    pub auto_run: bool,
    pub room: Option<u32>,
    pub stall_after: Duration,
    pub on_stall: OnStall,
    pub relogin: Option<Relogin>,
    pub relogin_every: Option<Duration>,
    pub restart_on_error: bool,
    pub resume: bool,
    pub script: Option<Script>,
    pub schedules: Vec<Schedule>,
    pub gear: BTreeMap<String, Gear>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Script {
    pub path: PathBuf,
    pub args: Vec<(String, String)>,
}

pub fn find(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return Ok(path.to_path_buf());
    }
    let candidates = [
        Some(PathBuf::from(FILE_NAME)),
        default_home().map(|h| h.join(FILE_NAME)),
    ];
    candidates
        .iter()
        .flatten()
        .find(|p| p.is_file())
        .cloned()
        .ok_or_else(|| {
            let looked: Vec<String> = candidates
                .iter()
                .flatten()
                .map(|p| p.display().to_string())
                .collect();
            format!("no config at {}", looked.join(" or "))
        })
}

pub fn default_home() -> Option<PathBuf> {
    home(std::env::var_os("AQX_HOME"), std::env::var_os("HOME"))
}

pub fn skua_home() -> Result<PathBuf, String> {
    default_home()
        .map(|home| home.join("skua"))
        .ok_or_else(|| "couldn't find a home folder for the Skua scripts. Set AQX_HOME".to_owned())
}

fn home(aqx_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    match aqx_home.filter(|dir| !dir.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => home.map(|home| PathBuf::from(home).join("aqx")),
    }
}

pub fn load(path: &Path) -> Result<Vec<Account>, String> {
    let accounts = load_quietly(path)?;
    warn_if_others_can_read(path);
    Ok(accounts)
}

pub fn load_quietly(path: &Path) -> Result<Vec<Account>, String> {
    let at = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let path = std::path::absolute(path).map_err(|e| at(&e))?;
    let text = std::fs::read_to_string(&path).map_err(|e| at(&e))?;
    read(&text, path.parent().unwrap_or(Path::new("."))).map_err(|e| at(&e))
}

pub fn keep_alive(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| parse(&text).ok())
        .is_some_and(|config| config.keep_alive)
}

pub fn keep_awake(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| parse(&text).ok())
        .is_some_and(|config| config.keep_awake)
}

pub fn skua_update(path: &Path) -> SkuaUpdate {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| parse(&text).ok())
        .map_or(SkuaUpdate::Off, |config| config.skua.update)
}

pub fn read(text: &str, dir: &Path) -> Result<Vec<Account>, String> {
    let config = parse(text)?;
    let accounts = config.accounts(dir)?;
    config.armies(&accounts)?;
    Ok(accounts)
}

pub fn armies(path: &Path) -> Result<Vec<ArmyConfig>, String> {
    let at = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let path = std::path::absolute(path).map_err(|e| at(&e))?;
    let text = std::fs::read_to_string(&path).map_err(|e| at(&e))?;
    let config = parse(&text).map_err(|e| at(&e))?;
    let accounts = config
        .accounts(path.parent().unwrap_or(Path::new(".")))
        .map_err(|e| at(&e))?;
    config.armies(&accounts).map_err(|e| at(&e))
}

fn password<'de, D: serde::Deserializer<'de>>(given: D) -> Result<String, D::Error> {
    String::deserialize(given)
        .map_err(|_| serde::de::Error::custom("password must be a quoted string"))
}

fn parse(text: &str) -> Result<Config, String> {
    toml::from_str(text).map_err(|e: toml::de::Error| {
        let Some(span) = e.span() else {
            return e.message().to_owned();
        };
        let before = &text[..span.start];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        format!("line {line}, column {column}: {}", e.message())
    })
}

impl Config {
    pub fn accounts(&self, dir: &Path) -> Result<Vec<Account>, String> {
        if self.accounts.is_empty() {
            return Err("there is no [[account]]".into());
        }
        let accounts: Vec<Account> = self
            .accounts
            .iter()
            .map(|a| a.resolve(&self.defaults, dir))
            .collect::<Result<_, _>>()?;
        let mut names: Vec<String> = accounts.iter().map(|a| a.name.to_lowercase()).collect();
        names.sort_unstable();
        if let Some(twice) = names.windows(2).find(|w| w[0] == w[1]) {
            return Err(format!(
                "two accounts are named {}; give one a `name`",
                twice[0]
            ));
        }
        Ok(accounts)
    }
}

impl Config {
    fn armies(&self, accounts: &[Account]) -> Result<Vec<ArmyConfig>, String> {
        let mut armies: Vec<ArmyConfig> = Vec::new();
        for army in &self.armies {
            let name = army.name.trim();
            if name.is_empty() {
                return Err("an [[army]] has no name".into());
            }
            if armies.iter().any(|a| a.name.eq_ignore_ascii_case(name)) {
                return Err(format!("two armies are named {name}"));
            }
            if army.accounts.is_empty() {
                return Err(format!("army {name} lists no accounts"));
            }
            let mut members: Vec<String> = Vec::new();
            for listed in &army.accounts {
                let account = accounts
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case(listed.trim()))
                    .ok_or_else(|| format!("army {name} lists {listed}, which isn't an account"))?;
                if members.contains(&account.name) {
                    return Err(format!("army {name} lists {listed} twice"));
                }
                members.push(account.name.clone());
            }
            armies.push(ArmyConfig {
                name: name.to_owned(),
                accounts: members,
                room: army.room,
            });
        }
        Ok(armies)
    }
}

impl AccountConfig {
    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.user)
    }

    fn resolve(&self, defaults: &Settings, dir: &Path) -> Result<Account, String> {
        let name = self.name().to_owned();
        let settings = Settings {
            server: self.server.clone(),
            client_version: None,
            auto_start: self.auto_start,
            auto_run: self.auto_run,
            auto_relogin: self.auto_relogin,
            relogin_delay: self.relogin_delay,
            relogin_attempts: self.relogin_attempts,
            relogin_every: self.relogin_every,
            restart_on_error: self.restart_on_error,
            resume: self.resume,
            room: self.room,
            stall_after: self.stall_after,
            on_stall: self.on_stall,
            gear: self.gear.clone(),
        };
        let gear = settings.gear_sets(defaults);
        let settings = settings.or(defaults);
        let server = settings.server.ok_or_else(|| {
            format!("account {name} has no server; set `server` on it or in [defaults]")
        })?;
        let relogin = match settings.auto_relogin {
            Some(false)
                if settings.relogin_delay.is_some() || settings.relogin_attempts.is_some() =>
            {
                return Err(format!(
                    "account {name} sets relogin_delay or relogin_attempts with auto_relogin off"
                ));
            }
            Some(false) => None,
            Some(true) | None => Some(Relogin {
                delay: settings.relogin_delay.unwrap_or(RELOGIN_DELAY_DEFAULT),
                attempts: settings.relogin_attempts,
            }),
        };
        if relogin.is_some_and(|r| r.delay < RELOGIN_DELAY_MIN) {
            return Err(format!("account {name}: relogin_delay is at least 4s"));
        }
        if settings.relogin_attempts == Some(0) {
            return Err(format!(
                "account {name}: relogin_attempts is at least 1; turn auto_relogin off instead"
            ));
        }
        if settings
            .relogin_every
            .is_some_and(|every| every < RELOGIN_EVERY_MIN)
        {
            return Err(format!("account {name}: relogin_every is at least 5m"));
        }
        let script = match &self.script {
            Some(path) => Some(Script {
                path: dir.join(path),
                args: script_args(&self.args, &format!("account {name}: args"))?,
            }),
            None if self.args.is_empty() => None,
            None => return Err(format!("account {name} has args but no script")),
        };
        let schedules = self
            .schedule
            .iter()
            .enumerate()
            .map(|(i, s)| s.resolve(&format!("account {name}: schedule {}", i + 1), dir))
            .collect::<Result<_, _>>()?;
        Ok(Account {
            user: self.user.clone(),
            password: self.password.clone(),
            server,
            client_version: settings.client_version,
            auto_start: settings.auto_start.unwrap_or(true),
            auto_run: settings.auto_run.unwrap_or(true),
            room: settings.room,
            stall_after: settings.stall_after.unwrap_or(STALL_AFTER_DEFAULT),
            on_stall: settings.on_stall.unwrap_or_default(),
            relogin,
            relogin_every: settings.relogin_every,
            restart_on_error: settings.restart_on_error.unwrap_or(false),
            resume: settings.resume.unwrap_or(false),
            script,
            schedules,
            gear,
            name,
        })
    }
}

impl ScheduleConfig {
    fn resolve(&self, label: &str, dir: &Path) -> Result<Schedule, String> {
        let at = schedule::parse_time(&self.at).ok_or_else(|| {
            format!(
                "{label}: at = {:?} isn't a time like \"21:00\" or \"9pm\"",
                self.at
            )
        })?;
        let days = match &self.days {
            None => Days::EVERY,
            Some(days) if days.is_empty() => {
                return Err(format!(
                    "{label}: days is empty; leave it out to run every day"
                ));
            }
            Some(days) => Days::of(
                &days
                    .iter()
                    .map(|day| {
                        schedule::parse_day(day).ok_or_else(|| {
                            format!("{label}: {day:?} isn't a day like \"fri\" or \"friday\"")
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        };
        let tz = self
            .tz
            .as_deref()
            .map(|tz| {
                TimeZone::get(tz).map_err(|_| {
                    format!("{label}: {tz:?} isn't a time zone like \"America/New_York\"")
                })
            })
            .transpose()?;
        let script = match &self.script {
            Some(path) => Some(Script {
                path: dir.join(path),
                args: script_args(&self.args, &format!("{label}: args"))?,
            }),
            None if !self.args.is_empty() => {
                return Err(format!("{label} has args but no script"));
            }
            None if self.relogin => None,
            None => return Err(format!("{label} needs a script or relogin = true")),
        };
        Ok(Schedule {
            at,
            days,
            tz,
            script,
            relogin: self.relogin,
        })
    }
}

fn script_args(args: &toml::Table, label: &str) -> Result<Vec<(String, String)>, String> {
    args.iter()
        .map(|(key, value)| {
            let text = match value {
                toml::Value::String(s) => s.clone(),
                toml::Value::Integer(n) => n.to_string(),
                toml::Value::Float(f) => f.to_string(),
                toml::Value::Boolean(b) => b.to_string(),
                other => {
                    return Err(format!(
                        "{label}.{key} is a {}; use a string, number or boolean",
                        other.type_str()
                    ));
                }
            };
            Ok((key.clone(), text))
        })
        .collect()
}

pub fn schema() -> String {
    serde_json::to_string_pretty(&schemars::schema_for!(Config)).expect("a schema serializes")
}

fn duration_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({ "type": "string", "pattern": r"^\s*\d+\s*(ms|s|m|h)?\s*$" })
}

fn time_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({ "type": "string", "pattern": r"^\s*\d{1,2}(:\d{2})?\s*([aApP][mM])?\s*$" })
}

fn args_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({ "type": "object", "additionalProperties": { "type": ["string", "number", "boolean"] } })
}

fn duration<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
    let text = String::deserialize(d)?;
    parse_duration(&text).map(Some).ok_or_else(|| {
        serde::de::Error::custom(format!(
            "{text:?} isn't a duration like \"90s\", \"5m\" or \"1h\""
        ))
    })
}

pub fn parse_duration(text: &str) -> Option<Duration> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let n: u32 = text[..split].parse().ok()?;
    let unit = match text[split..].trim() {
        "ms" => Duration::from_millis(1),
        "s" | "" => Duration::from_secs(1),
        "m" => Duration::from_secs(60),
        "h" => Duration::from_secs(3600),
        _ => return None,
    };
    unit.checked_mul(n)
}

fn warn_if_others_can_read(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path)
        && meta.permissions().mode() & 0o077 != 0
    {
        eprintln!(
            "warning: {} holds passwords and other users can read it; run chmod 600 on it",
            path.display()
        );
    }
}

#[cfg(test)]
impl Account {
    pub fn for_tests(name: &str) -> Account {
        Account {
            name: name.into(),
            user: name.into(),
            password: "x".into(),
            server: "Twilly".into(),
            client_version: None,
            auto_start: false,
            auto_run: true,
            room: None,
            stall_after: STALL_AFTER_DEFAULT,
            on_stall: OnStall::Relogin,
            relogin: None,
            relogin_every: None,
            restart_on_error: false,
            resume: false,
            script: None,
            schedules: Vec::new(),
            gear: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO: &str = r#"
        [defaults]
        server = "Twilly"
        client_version = "5.32"
        relogin_delay = "30s"
        relogin_every = "2h"
        restart_on_error = true
        resume = true
        room = 1234
        stall_after = "90s"
        on_stall = "relogin"
        auto_run = false

        [[account]]
        user = "player1"
        password = "x"
        script = "scripts/farm.ts"
        args = { target = 7500, fast = true, label = "a=b" }
        auto_start = false

        [[account.schedule]]
        at = "9pm"
        script = "scripts/dailies.ts"

        [[account.schedule]]
        at = "00:30"
        days = ["Fri", "saturday"]
        tz = "America/New_York"
        script = "scripts/weekly.ts"
        args = { fast = true }

        [[account]]
        name = "healer"
        user = "player2"
        password = "y"
        server = "Yorumi"
        relogin_attempts = 2
        restart_on_error = false
        resume = false
        auto_run = true
    "#;

    fn accounts(text: &str) -> Result<Vec<Account>, String> {
        parse(text)?.accounts(Path::new("/srv/aqx"))
    }

    #[test]
    fn client_version_is_set_for_every_account_only_and_api_is_refused() {
        let account = |key: &str| {
            format!(
                "[[account]]\nuser = \"player1\"\npassword = \"x\"\nserver = \"Twilly\"\n{key}\n"
            )
        };
        for (text, field) in [
            (account("client_version = \"5.32\""), "client_version"),
            (account("api = \"http://127.0.0.1:8787\""), "api"),
            (
                format!(
                    "[defaults]\napi = \"http://127.0.0.1:8787\"\n{}",
                    account("")
                ),
                "api",
            ),
        ] {
            assert!(
                accounts(&text)
                    .unwrap_err()
                    .contains(&format!("unknown field `{field}`")),
                "{text}"
            );
        }
    }

    #[test]
    fn an_account_takes_the_defaults_it_does_not_override() {
        let [first, healer] = accounts(TWO).unwrap().try_into().unwrap();
        assert_eq!(first.name, "player1", "an account is named after its user");
        assert_eq!(first.server, "Twilly");
        assert_eq!(first.client_version.as_deref(), Some("5.32"));
        assert!(!first.auto_start);
        assert_eq!(
            (first.room, first.stall_after, first.on_stall),
            (Some(1234), Duration::from_secs(90), OnStall::Relogin)
        );
        assert_eq!(
            first.relogin,
            Some(Relogin {
                delay: Duration::from_secs(30),
                attempts: None
            })
        );
        assert!(first.restart_on_error && first.resume && !first.auto_run);
        let script = first.script.unwrap();
        assert_eq!(script.path, PathBuf::from("/srv/aqx/scripts/farm.ts"));
        let mut args = script.args;
        args.sort();
        let args: Vec<(&str, &str)> = args.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(
            args,
            [("fast", "true"), ("label", "a=b"), ("target", "7500")]
        );
        let [dailies, weekly] = first.schedules.try_into().unwrap();
        assert_eq!(
            (dailies.at, dailies.days, dailies.tz),
            (jiff::civil::time(21, 0, 0, 0), Days::EVERY, None)
        );
        assert_eq!(
            dailies.script.unwrap().path,
            PathBuf::from("/srv/aqx/scripts/dailies.ts")
        );
        assert_eq!(
            (weekly.at, weekly.days),
            (
                jiff::civil::time(0, 30, 0, 0),
                Days::of(&[jiff::civil::Weekday::Friday, jiff::civil::Weekday::Saturday])
            )
        );
        assert_eq!(weekly.tz, Some(TimeZone::get("America/New_York").unwrap()));
        assert_eq!(
            weekly.script.unwrap().args,
            [("fast".into(), "true".into())]
        );

        assert_eq!(
            (healer.name.as_str(), healer.user.as_str()),
            ("healer", "player2")
        );
        assert_eq!(healer.server, "Yorumi");
        assert!(
            healer.auto_start,
            "accounts log in when a session starts unless auto_start is off"
        );
        assert_eq!(healer.script, None);
        assert!(healer.schedules.is_empty());
        assert_eq!(
            healer.relogin,
            Some(Relogin {
                delay: Duration::from_secs(30),
                attempts: Some(2)
            })
        );
        assert_eq!(healer.relogin_every, Some(Duration::from_secs(7200)));
        assert!(
            !healer.restart_on_error && !healer.resume && healer.auto_run,
            "an account overrides a default"
        );
    }

    #[test]
    fn rejects_typos_missing_servers_stray_args_and_twins() {
        let one =
            |extra: &str| format!("[[account]]\nuser = \"player1\"\npassword = \"x\"\n{extra}");
        assert!(accounts(&one("pasword = \"x\"\nserver = \"Twilly\"")).is_err());
        assert!(accounts(&one("")).unwrap_err().contains("has no server"));
        let broken =
            accounts("[[account]]\nuser = \"player1\"\npassword = \"hunter2\n").unwrap_err();
        assert!(
            broken.starts_with("line 3, column ") && !broken.contains("hunter2"),
            "a parse error names the place, not the text: {broken}"
        );
        let unquoted =
            accounts("[[account]]\nuser = \"player1\"\npassword = 123456\n").unwrap_err();
        assert!(
            unquoted.contains("password") && !unquoted.contains("123456"),
            "a mistyped password stays out of the error: {unquoted}"
        );
        assert!(
            accounts(&one("server = \"Twilly\"\nstall_after = \"soon\""))
                .unwrap_err()
                .contains("isn't a duration")
        );
        assert!(accounts(&one("server = \"Twilly\"\non_stall = \"panic\"")).is_err());
        assert_eq!(parse_duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_duration("2h"), Some(Duration::from_secs(7200)));
        assert_eq!(parse_duration("45"), Some(Duration::from_secs(45)));
        let relogin = |extra: &str| accounts(&one(&format!("server = \"Twilly\"\n{extra}")));
        assert_eq!(
            relogin("").unwrap()[0].relogin,
            Some(Relogin {
                delay: Duration::from_secs(5),
                attempts: None
            }),
            "an account logs back in by default"
        );
        assert_eq!(relogin("auto_relogin = false").unwrap()[0].relogin, None);
        assert_eq!(relogin("").unwrap()[0].relogin_every, None);
        assert_eq!(
            relogin("relogin_every = \"4h\"").unwrap()[0].relogin_every,
            Some(Duration::from_secs(4 * 3600))
        );
        for bad in [
            "auto_relogin = false\nrelogin_attempts = 3",
            "auto_relogin = false\nrelogin_delay = \"10s\"",
            "relogin_delay = \"3s\"",
            "relogin_attempts = 0",
            "relogin_every = \"4m\"",
            "autologin = false",
            "reconnect = 30",
            "reconnect_attempts = 2",
        ] {
            assert!(relogin(bad).is_err(), "{bad}");
        }
        assert!(
            accounts(&one("server = \"Twilly\"\nargs = { n = 1 }"))
                .unwrap_err()
                .contains("args but no script")
        );
        assert!(
            accounts(&one(
                "server = \"Twilly\"\nscript = \"a.ts\"\nargs = { n = [1] }"
            ))
            .unwrap_err()
            .contains("args.n is a array")
        );
        for (bad, why) in [
            ("at = \"25:00\"", "isn't a time"),
            ("at = \"9pm\"\ndays = []", "days is empty"),
            ("at = \"9pm\"\ndays = [\"fryday\"]", "isn't a day"),
            ("at = \"9pm\"\ntz = \"Mars/Olympus\"", "isn't a time zone"),
            (
                "at = \"9pm\"\nargs = { n = [1] }",
                "schedule 1: args.n is a array",
            ),
        ] {
            let text = one(&format!(
                "server = \"Twilly\"\n[[account.schedule]]\nscript = \"a.ts\"\n{bad}"
            ));
            let error = accounts(&text).unwrap_err();
            assert!(error.contains(why), "{bad}: {error}");
        }
        let scriptless = |extra: &str| {
            accounts(&one(&format!(
                "server = \"Twilly\"\n[[account.schedule]]\nat = \"9pm\"\n{extra}"
            )))
        };
        assert!(
            scriptless("")
                .unwrap_err()
                .contains("needs a script or relogin = true")
        );
        assert!(
            scriptless("relogin = true\nargs = { n = 1 }")
                .unwrap_err()
                .contains("args but no script")
        );
        let [account] = scriptless("relogin = true").unwrap().try_into().unwrap();
        assert!(account.schedules[0].relogin && account.schedules[0].script.is_none());
        assert!(
            accounts("[defaults]\nserver = \"Twilly\"")
                .unwrap_err()
                .contains("no [[account]]")
        );
        let twins = format!(
            "[defaults]\nserver = \"Twilly\"\n{}\n[[account]]\nname = \"Player1\"\nuser = \"player2\"\npassword = \"y\"",
            one("")
        );
        assert!(
            accounts(&twins)
                .unwrap_err()
                .contains("two accounts are named player1")
        );
    }

    #[test]
    fn an_accounts_gear_set_replaces_only_the_pieces_it_names() {
        let [main, alt] = accounts(
            r#"
            [defaults]
            server = "Twilly"

            [defaults.gear.boss]
            weapon = "Necrotic Sword of Doom"
            cape = "Cape of Awe"
            use = ["Potent Battle Elixir"]

            [[account]]
            name = "main"
            user = "player1"
            password = "x"

            [account.gear.boss]
            class = "Legion Revenant"

            [account.gear.solo]
            class = "ArchPaladin"

            [[account]]
            name = "alt"
            user = "player2"
            password = "y"

            [account.gear.boss]
            weapon = "Exalted Apotheosis"
            use = []
            "#,
        )
        .unwrap()
        .try_into()
        .unwrap();
        let set = |class: Option<&str>, weapon: &str, used: &[&str]| Gear {
            class: class.map(Into::into),
            weapon: Some(weapon.into()),
            cape: Some("Cape of Awe".into()),
            use_items: used.iter().map(|&u| u.into()).collect(),
            ..Gear::default()
        };
        assert_eq!(
            main.gear,
            BTreeMap::from([
                (
                    "boss".into(),
                    set(
                        Some("Legion Revenant"),
                        "Necrotic Sword of Doom",
                        &["Potent Battle Elixir"]
                    )
                ),
                (
                    "solo".into(),
                    Gear {
                        class: Some("ArchPaladin".into()),
                        ..Gear::default()
                    }
                ),
            ])
        );
        assert_eq!(
            alt.gear,
            BTreeMap::from([("boss".into(), set(None, "Exalted Apotheosis", &[]))]),
            "an empty use clears the default elixirs"
        );
        let typo = accounts(
            "[defaults]\nserver = \"Twilly\"\n[[account]]\nuser = \"p\"\npassword = \"x\"\n[account.gear.boss]\nweapom = \"Sword\"\n",
        )
        .unwrap_err();
        assert!(typo.contains("unknown field `weapom`"), "{typo}");
    }

    #[test]
    fn an_army_lists_accounts_by_name_in_order() {
        let accounts = r#"
            [defaults]
            server = "Twilly"

            [[account]]
            name = "main"
            user = "player1"
            password = "x"

            [[account]]
            user = "player2"
            password = "y"
        "#;
        let armies = |extra: &str| {
            let config = parse(&format!("{accounts}\n{extra}")).unwrap();
            let accounts = config.accounts(Path::new("/srv/aqx")).unwrap();
            config.armies(&accounts)
        };
        assert_eq!(
            armies("[[army]]\nname = \"ultras\"\naccounts = [\"PLAYER2\", \"Main\"]\nroom = 4821")
                .unwrap(),
            [ArmyConfig {
                name: "ultras".into(),
                accounts: vec!["player2".into(), "main".into()],
                room: Some(4821),
            }]
        );
        for (bad, why) in [
            (
                "[[army]]\nname = \"u\"\naccounts = [\"alt9\"]",
                "lists alt9, which isn't an account",
            ),
            (
                "[[army]]\nname = \"u\"\naccounts = [\"main\", \"MAIN\"]",
                "lists MAIN twice",
            ),
            ("[[army]]\nname = \"u\"\naccounts = []", "lists no accounts"),
            (
                "[[army]]\nname = \" \"\naccounts = [\"main\"]",
                "has no name",
            ),
            (
                "[[army]]\nname = \"u\"\naccounts = [\"main\"]\n[[army]]\nname = \"U\"\naccounts = [\"main\"]",
                "two armies are named U",
            ),
        ] {
            let error = armies(bad).unwrap_err();
            assert!(error.contains(why), "{bad}: {error}");
        }
        let typo = parse(&format!(
            "{accounts}\n[[army]]\nname = \"u\"\nacounts = [\"main\"]"
        ));
        assert!(typo.unwrap_err().contains("unknown field `acounts`"));
        assert!(
            read(
                &format!("{accounts}\n[[army]]\nname = \"u\"\naccounts = [\"alt9\"]"),
                Path::new("/srv/aqx")
            )
            .is_err(),
            "loading the config checks its armies"
        );
    }

    #[test]
    fn the_fallback_home_is_aqx_home_or_a_aqx_folder_in_the_home_directory() {
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(
            home(None, os("/Users/player1")),
            Some(PathBuf::from("/Users/player1/aqx"))
        );
        assert_eq!(
            home(os("/srv/bots"), os("/Users/player1")),
            Some(PathBuf::from("/srv/bots"))
        );
        assert_eq!(
            home(os(""), os("/Users/player1")),
            Some(PathBuf::from("/Users/player1/aqx")),
            "an empty AQX_HOME is unset"
        );
        assert_eq!(home(None, None), None);
    }

    #[test]
    fn skua_update_is_off_unless_set() {
        let one = "[[account]]\nuser = \"player1\"\npassword = \"x\"\nserver = \"Twilly\"\n";
        assert_eq!(parse(one).unwrap().skua.update, SkuaUpdate::Off);
        assert_eq!(
            parse(&format!("[skua]\nupdate = \"check\"\n{one}"))
                .unwrap()
                .skua
                .update,
            SkuaUpdate::Check
        );
        assert!(parse(&format!("[skua]\nupdate = \"daily\"\n{one}")).is_err());
    }

    #[test]
    fn keep_alive_is_a_session_setting_off_by_default() {
        let one = "[[account]]\nuser = \"player1\"\npassword = \"x\"\nserver = \"Twilly\"\n";
        assert!(!parse(one).unwrap().keep_alive);
        assert!(
            parse(&format!("keep_alive = true\n{one}"))
                .unwrap()
                .keep_alive
        );
        assert!(
            parse(&format!("[defaults]\nkeep_alive = true\n{one}")).is_err(),
            "it isn't an account setting"
        );
    }

    #[test]
    fn the_config_guide_example_loads() {
        let page = include_str!("../../../docs/config.md");
        let example = page
            .split_once("```toml\n")
            .and_then(|(_, rest)| rest.split_once("```"))
            .expect("a toml example")
            .0;
        let names: Vec<String> = accounts(example)
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["player1", "healer"]);
        let schema: serde_json::Value = serde_json::from_str(&schema()).unwrap();
        let defs = schema["$defs"].as_object().unwrap().values();
        let keys = defs.flat_map(|def| {
            let fields = def["properties"]
                .as_object()
                .into_iter()
                .flat_map(|p| p.keys().cloned());
            let values = def["oneOf"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v["const"].as_str().map(String::from));
            fields.chain(values).collect::<Vec<_>>()
        });
        let missing: Vec<String> = keys
            .filter(|key| !page.contains(&format!("`{key}`")))
            .collect();
        assert!(
            missing.is_empty(),
            "docs/config.md doesn't mention {missing:?}"
        );
    }

    #[test]
    fn the_schema_describes_every_key() {
        let schema: serde_json::Value = serde_json::from_str(&schema()).unwrap();
        let settings = schema["$defs"]["Settings"]["properties"]
            .as_object()
            .unwrap();
        let account = schema["$defs"]["AccountConfig"]["properties"]
            .as_object()
            .unwrap();
        for (key, field) in settings.iter().chain(account.iter()) {
            assert!(
                field.get("description").is_some(),
                "{key} has no description"
            );
        }
        assert!(account.contains_key("password") && settings.contains_key("on_stall"));
    }
}
