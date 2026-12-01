mod support;

use aqx_script::skua::{self, Kind, SkuaScript, worker};
use aqx_script::{Cancel, Outcome};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use support::{Dir, FARM, Fake, data};

const HELLO: &str = r#"
using CommunityToolkit.Mvvm.DependencyInjection;
using Skua.Core.Interfaces;

public class Hello
{
    public void ScriptMain(IScriptInterface bot)
    {
        bot.Log($"version {bot.Version?.ToString() ?? "unknown"}");
        bot.Options.JoinMapTries = 5;
        bot.Log($"tries {bot.Options.JoinMapTries}, default delay {bot.Options.ActionDelay}, exit {bot.ShouldExit}");
        bot.ShowMessageBox("Continue?", "Question", true);
        Ioc.Default.GetRequiredService<IThemeService>().ApplyBaseTheme(false);
        bot.Log($"picked {Ioc.Default.GetRequiredService<IFileDialogService>().OpenFile() ?? "nothing"}");
        var plugins = Ioc.Default.GetRequiredService<IPluginManager>();
        bot.Log($"plugins {plugins.Containers.Count}, missing {plugins.GetContainer("Example") is null}");
        int runs = 0;
        bot.Handlers.RegisterHandler(5, _ => ++runs < 3, "count");
        for (int i = 0; i < 100 && runs < 3; i++)
            bot.Sleep(20);
        bot.Sleep(300);
        bot.Log($"handler ran {runs} times");
    }
}
"#;

const STATS: &str = r#"
using Skua.Core.Interfaces;

public class ReadStats
{
    public void ScriptMain(IScriptInterface bot)
    {
        bot.Map.Jump("r2", "Left");
        for (int i = 0; i < 50 && (bot.Player.Stats?.CriticalMultiplier ?? 0) == 0; i++)
            bot.Sleep(20);
        var leaf = bot.Flash.GetGameObject<JObject>("world.myAvatar.dataLeaf");
        var action = bot.Flash.GetGameObject<JObject>("world.actions.active[3]");
        bot.Log($"mana {leaf?["intMP"]}, rate {leaf?["sta"]?["$cmc"]}, skill cost {action?["mp"]}");
        var s = bot.Player.Stats!;
        bot.Log($"{s.Strength} {s.AttackPower} {s.SpellPower} {s.CriticalChance} {s.CriticalMultiplier} {s.Haste}");
        bot.Log($"coins {bot.Flash.GetGameObject<int>("world.myAvatar.objData.intCoins")}");
        bot.Log($"user {bot.Flash.GetGameObject("sfc.myUserName")}");
        bot.Log($"id {bot.Player.ID}, in r2: {string.Join(", ", bot.Map.CellPlayers!.Select(p => $"{p.Name} {p.EntID}"))}");
        bot.Log($"names {string.Join(", ", bot.Map.PlayerNames!)}, exists {bot.Map.PlayerExists("player1")}");
        var monsters = Newtonsoft.Json.Linq.JArray.Parse(bot.Flash.Call("availableMonsters")!);
        bot.Log($"monsters in r2: {string.Join(", ", monsters.Select(m => $"{m["strMonName"]} {m["MonMapID"]} {m["intHP"]}"))}");
    }
}
"#;

const STOPS: &str = r#"
using Skua.Core.Interfaces;

public class Stops
{
    public void ScriptMain(IScriptInterface bot)
    {
        bot.Events.ScriptStopping += e =>
        {
            bot.Sleep(3000);
            bot.Log($"stopping handler finished, crashed {e is not null}");
            return true;
        };
        if ("MODE" == "finish")
            return;
        bot.StopAsync(true).GetAwaiter().GetResult();
        bot.Map.Jump("r2", "Left");
    }
}
"#;

const IN_PLACE: &str = r#"
using Skua.Core.Interfaces;

public class InPlace
{
    public void ScriptMain(IScriptInterface bot)
    {
        bot.Map.Jump("Enter", "Spawn");
        bot.Map.Join("farm-99999", "r2", "Left");
        bot.Log($"last map {bot.Map.LastMap}, counter handler {bot.Combat.EnableCounterHandler}");
    }
}
"#;

#[test]
#[ignore = "run with npm run skua:test"]
fn the_skua_host_runs_a_script_against_the_session() {
    let (outcome, logs, _) = Fake::start(|_, _| {}).run(HELLO);
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert_eq!(
        logs,
        [
            "version unknown",
            "tries 5, default delay 800, exit False",
            "Question: Continue? (dismissed, as if the window were closed)",
            "picked nothing",
            "plugins 0, missing True",
            "handler ran 3 times"
        ]
    );
}
#[test]
#[ignore = "run with npm run skua:test"]
fn a_host_stopped_while_starting_exits_quietly() {
    let dir = Dir::new();
    let path = dir.script(HELLO);
    let mut child = Command::new(worker(&mut || {}).unwrap())
        .arg("serve")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.contains("\"call\":\"listen\""), "{line}");
    writeln!(stdin, "{{\"stop\":{{}}}}").unwrap();
    drop(stdin);
    let status = child.wait().unwrap();
    let mut errors = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut errors)
        .unwrap();
    assert!(
        status.success() && !errors.contains("Unhandled exception"),
        "{status} {errors}"
    );
}
#[test]
#[ignore = "run with npm run skua:test"]
fn stopping_from_the_script_unwinds_it_and_lets_its_stopping_handlers_finish() {
    let (outcome, logs, sent) = Fake::start(|_, _| {}).run(&STOPS.replace("MODE", "stop"));
    assert!(
        matches!(outcome, Outcome::Stopped(_)),
        "{outcome:?} {logs:?}"
    );
    assert!(
        !sent.iter().any(|m| m.contains("%moveToCell%5%r2%")),
        "{sent:?}"
    );
    assert!(
        logs.contains(&"stopping handler finished, crashed False".into()),
        "{logs:?}"
    );
}
#[test]
#[ignore = "run with npm run skua:test"]
fn a_stopping_handler_that_never_returns_cannot_hold_the_run_open() {
    let source = r#"
using Skua.Core.Interfaces;
public class Stuck {
    public void ScriptMain(IScriptInterface bot) {
        bot.Events.ScriptStopping += _ => { Thread.Sleep(Timeout.Infinite); return true; };
        bot.Stop();
    }
}
"#;
    let started = std::time::Instant::now();
    let (outcome, logs, _) = Fake::start(|_, _| {}).run(source);
    assert!(
        matches!(outcome, Outcome::Stopped(_)),
        "{outcome:?} {logs:?}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}
#[test]
#[ignore = "run with npm run skua:test"]
fn a_script_that_returns_raises_no_script_stopping() {
    let (outcome, logs, _) = Fake::start(|_, _| {}).run(&STOPS.replace("MODE", "finish"));
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert!(
        !logs.iter().any(|s| s.contains("stopping handler")),
        "{logs:?}"
    );
}
#[test]
#[ignore = "run with npm run skua:test"]
fn a_script_reads_the_players_id_cell_and_combat_stats() {
    let map = FARM.replace(r#""strUsername":"player1""#, r#""strUsername":"Player1""#);
    let (outcome, logs, _)=Fake::start_with(&map, json!([]), json!([]), |message,wire| if message.contains("%moveToCell%") {
        wire.object(r#"{"cmd":"balance","intGold":10,"intCoins":50}"#);
        wire.object(r#"{"cmd":"stu","sta":{"$STR":7,"$ap":14,"$sp":37,"$tcr":0.08,"$scm":1.66,"$tha":0.03,"$cmc":0.75}}"#);
    }).run(STATS);
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    for expected in [
        "7 14 37 0.08 1.66 0.03",
        "mana 100, rate 0.75, skill cost 20",
        "coins 50",
        "user \"player1\"",
        "id 1001, in r2: player1 1001",
        "names player1, exists True",
    ] {
        assert!(logs.contains(&expected.into()), "{logs:?}");
    }
    assert!(
        logs.iter()
            .any(|s| s.starts_with("monsters in r2: Treeant 2 ")),
        "{logs:?}"
    );
}

#[test]
#[ignore = "run with npm run skua:test"]
fn a_script_sees_party_members_and_leader_changes() {
    let script = r#"
public class Party {
    public void ScriptMain(IScriptInterface bot) {
        foreach (var cell in new[] { "r1", "r2", "r1", "r2", "r1", "r2", "r1" }) {
            bot.Map.Jump(cell, "Left", false);
            var leader = bot.Flash.GetGameObject<string>("world.partyOwner");
            var members = bot.Flash.GetGameObject<string[]>("world.partyMembers");
            bot.Log($"{leader}/{string.Join(",", members!)}");
        }
    }
}"#;
    let mut changes = [
        r#"{"cmd":"pa","owner":"Player2","ul":["Player2","Player1"]}"#,
        r#"{"cmd":"pa","owner":"Player3","ul":["Player3"]}"#,
        r#"{"cmd":"pr","owner":"Player3","unm":"Player2"}"#,
        r#"{"cmd":"pp","owner":"Player1"}"#,
        r#"{"cmd":"pr","owner":"Player1","unm":"PLAYER1"}"#,
        r#"{"cmd":"pa","owner":"Player1","ul":["Player4"]}"#,
        r#"{"cmd":"pc"}"#,
    ]
    .into_iter();
    let (outcome, logs, _) = Fake::start(move |message, wire| {
        if message.contains("%moveToCell%") {
            wire.object(changes.next().unwrap());
        }
    })
    .run(script);
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert_eq!(
        logs,
        [
            "Player2/player2",
            "Player2/player2,player3",
            "Player3/player3",
            "Player1/player3",
            "/",
            "Player1/player4",
            "/"
        ]
    );
}

#[test]
#[ignore = "run with npm run skua:test"]
fn a_script_reads_the_account_from_the_flash_object_paths() {
    let source = r#"
using Skua.Core.Interfaces;
public class ReadAccount
{
    public void ScriptMain(IScriptInterface bot)
    {
        bot.Log($"days {bot.Flash.GetGameObject("world.myAvatar.objData.iUpgDays")}");
        bot.Log($"slots {bot.Flash.GetGameObject<int>("world.myAvatar.objData.iBagSlots")} {bot.Flash.GetGameObject<int>("world.myAvatar.objData.iBankSlots")} {bot.Flash.GetGameObject<int>("world.myAvatar.objData.iHouseSlots")}");
        bot.Log($"hp {bot.Flash.GetGameObject<int>("world.uoTree.player2.intHP")}/{bot.Flash.GetGameObject<int>("world.uoTree.player2.intHPMax")}");
        bot.Log($"file {bot.Flash.GetGameObject<string>("world.strMapFileName")}");
        bot.Log($"account {bot.Flash.GetGameObject("world.myAvatar.objData.dCreated")} {bot.Flash.GetGameObject("world.myAvatar.objData.strGender")}");
        bot.Log($"prefs {string.Join(" ", new[] { "bGoto", "bFriend", "bParty", "bGuild", "bWhisper", "bDuel" }.Select(k => bot.Flash.GetGameObject<bool>($"uoPref.{k}")))}");
    }
}
"#;
    let mut map: Value = serde_json::from_str(FARM).unwrap();
    map["uoBranch"].as_array_mut().unwrap().push(json!({"entID":1002,"strUsername":"Player2","strFrame":"r1","intHP":1200,"intHPMax":3000,"intState":1}));
    let (outcome, logs, _) = Fake::start_config(
        &map.to_string(),
        json!([]),
        json!([]),
        json!({"iUpgDays":27,"iBagSlots":40,"iBankSlots":50,"iHouseSlots":20,"ia1":(1 << 8) | (1 << 13),"dCreated":"2015-01-01T00:00:00","strGender":"F"}),
        |_, _| {},
    )
    .run(source);
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    let [days, slots, hp, file, account, prefs] = &logs[..] else {
        panic!("{logs:?}")
    };
    assert_eq!(
        [days, slots, hp, file, prefs],
        [
            "days 27",
            "slots 40 50 20",
            "hp 1200/3000",
            "file farm/farm.swf",
            "prefs True True False True True False"
        ]
    );
    assert!(
        account.starts_with(r#"account "Thu Jan 1 00:00:00 GMT"#)
            && account.ends_with(r#" 2015" "F""#),
        "{account}"
    );
}
#[test]
#[ignore = "run with npm run skua:test"]
fn jumping_in_place_still_sends_and_joining_the_current_map_does_nothing() {
    let (outcome, logs, sent) = Fake::start(|_, _| {}).run(IN_PLACE);
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert_eq!(
        sent.iter()
            .filter(|m| m.starts_with("%xt%zm%moveToCell%5%Enter%Spawn%"))
            .count(),
        2,
        "{sent:?}"
    );
    assert!(
        !sent
            .iter()
            .any(|m| m.contains("%tfer%") || m.contains("%r2%")),
        "{sent:?}"
    );
    assert!(
        logs.contains(&"last map farm, counter handler False".into()),
        "{logs:?}"
    );
}

#[test]
fn protocol_fixtures_round_trip() {
    use aqx_script::skua::protocol::{Message, Request, Worker};
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skua/fixtures");
    for file in ["requests", "worker", "messages"] {
        let values: Vec<Value> = serde_json::from_str(
            &std::fs::read_to_string(root.join(format!("{file}.json"))).unwrap(),
        )
        .unwrap();
        for value in values {
            let encoded = match file {
                "requests" => {
                    serde_json::to_value(serde_json::from_value::<Request>(value.clone()).unwrap())
                        .unwrap()
                }
                "worker" => {
                    serde_json::to_value(serde_json::from_value::<Worker>(value.clone()).unwrap())
                        .unwrap()
                }
                _ => {
                    serde_json::to_value(serde_json::from_value::<Message>(value.clone()).unwrap())
                        .unwrap()
                }
            };
            assert_eq!(value, encoded, "{file}");
        }
    }
}

#[test]
#[ignore = "run with npm run skua:test"]
fn an_event_handler_can_wait_for_an_action_and_reads_its_state() {
    let source = r#"
using Skua.Core.Interfaces;
public class Events {
    bool finished;
    public void ScriptMain(IScriptInterface bot) {
        bot.Events.CellChanged += (map,cell,pad) => {
            if (cell != "r2") return;
            bot.Map.Jump("r3", "Left");
            bot.Log($"handler in {bot.Player.Cell}");
            finished = true;
        };
        bot.Flash.Call("jumpCorrectRoom", "r2", "Left", false, false);
        for (int i = 0; i < 100 && !Volatile.Read(ref finished); i++) bot.Sleep(20);
        if (!finished) throw new Exception("the cell handler did not finish");
        bot.Flash.Call("walkTo", 100, 200, 8);
        bot.Log($"position {bot.Flash.GetGameObject<int?>("world.myAvatar.pMC.x")},{bot.Flash.GetGameObject<int?>("world.myAvatar.pMC.y")}");
    }
}
"#;
    let (outcome, logs, sent) = Fake::start(|_, _| {}).run(source);
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert!(logs.contains(&"handler in r3".into()), "{logs:?}");
    assert!(logs.contains(&"position 100,200".into()), "{logs:?}");
    assert!(
        sent.iter().any(|m| m.contains("%mv%5%100%200%8%")),
        "{sent:?}"
    );
    assert!(
        sent.iter().any(|m| m.contains("%moveToCell%5%r3%Left%")),
        "{sent:?}"
    );
}

#[test]
#[ignore = "run with npm run skua:test"]
fn unknown_flash_calls_return_null() {
    let source = r#"
using Skua.Core.Interfaces;
public class UnknownFlash {
    public void ScriptMain(IScriptInterface bot) {
        bot.Log($"function {bot.Flash.CallGameFunction("world.myAvatar.loadMovieAtES", "Weapon", "item.swf", "Item") is null}");
        bot.Log($"path {bot.Flash.GetGameObject("world.ldr_map.contentLoaderInfo.url") is null}");
        bot.Log($"call {bot.Flash.Call("unknownFunction") is null}");
    }
}
"#;
    let (outcome, logs, _) = Fake::start(|_, _| {}).run(source);
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert_eq!(logs, ["function True", "path True", "call True"]);
}
#[test]
#[ignore = "run with npm run skua:test"]
fn flash_call_handlers_see_sent_and_received_packets() {
    let source = r#"
using Skua.Core.Interfaces;
public class FlashCalls {
    public void ScriptMain(IScriptInterface bot) {
        var seen = new System.Collections.Concurrent.ConcurrentQueue<string>();
        bot.Flash.FlashCall += (name, args) => seen.Enqueue($"{name} {args[0]}");
        bot.Send.Packet("%xt%zm%cmd%1%probe%");
        for (int i = 0; i < 100 && seen.Count < 3; i++) bot.Sleep(20);
        foreach (var call in seen) bot.Log(call);
    }
}
"#;
    let (outcome, logs, _) = Fake::start(|message, wire| {
        if message.contains("%probe%") {
            wire.send("%xt%probe%-1%You will not resist!%");
        }
    })
    .run(source);
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert_eq!(
        logs,
        [
            "packet %xt%zm%cmd%1%probe%",
            "packetFromServer %xt%probe%-1%You will not resist!%",
            r#"pext {"params":{"type":"str","dataObj":["probe","-1","You will not resist!"]}}"#,
        ]
    );
}
#[test]
#[ignore = "run with npm run skua:test"]
fn moving_cells_publishes_the_cell_changed_message() {
    let source = r#"
using CommunityToolkit.Mvvm.Messaging;
using Skua.Core.Interfaces;
using Skua.Core.Messaging;
public class CellMessages {
    public void ScriptMain(IScriptInterface bot) {
        string? moved = null;
        StrongReferenceMessenger.Default.Register<CellMessages, CellChangedMessage, int>(this, (int)MessageChannels.GameEvents, (_, m) => moved = $"{m.Map} {m.Cell} {m.Pad}");
        bot.Map.Jump("r2", "Left");
        bot.Wait.ForTrue(() => moved is not null, 50);
        bot.Log($"cell changed {moved}");
    }
}
"#;
    let (outcome, logs, _) = Fake::start(|_, _| {}).run(source);
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert!(
        logs.contains(&"cell changed farm r2 Left".into()),
        "{logs:?}"
    );
}

#[test]
#[ignore = "run with npm run skua:test"]
fn a_script_spinning_on_unchanged_state_is_paced_and_still_sees_changes() {
    let source = r#"
using System.Diagnostics;
using Skua.Core.Interfaces;
public class Spin {
    public void ScriptMain(IScriptInterface bot) {
        long reads = 0;
        var clock = Stopwatch.StartNew();
        while (clock.ElapsedMilliseconds < 500) { _ = bot.Player.Cell; reads++; }
        bot.Log($"paced {reads < 50000}");
        var jump = Task.Run(() => bot.Map.Jump("r2", "Left"));
        clock.Restart();
        while (bot.Player.Cell != "r2" && clock.ElapsedMilliseconds < 5000) { }
        jump.Wait();
        bot.Log($"saw {bot.Player.Cell}");
    }
}
"#;
    let (outcome, logs, _) = Fake::start(|_, _| {}).run(source);
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert_eq!(logs, ["paced True", "saw r2"]);
}

#[test]
#[ignore = "run with npm run skua:test"]
fn a_cached_script_does_not_load_the_compiler() {
    let source = r#"
using Skua.Core.Interfaces;
public class Cached {
    public void ScriptMain(IScriptInterface bot) {
        bot.Log($"compiler loaded {AppDomain.CurrentDomain.GetAssemblies().Any(a => a.GetName().Name!.StartsWith("Microsoft.CodeAnalysis"))}");
    }
}
"#;
    let (outcome, logs, _) = Fake::start(|_, _| {}).run(source);
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert!(logs.contains(&"compiler loaded False".into()), "{logs:?}");
}

#[test]
#[ignore = "run with npm run skua:test"]
fn cancellation_allows_stopping_handlers_to_act() {
    let cancel = Cancel::default();
    let signal = cancel.clone();
    let source = r#"
using Skua.Core.Interfaces;
public class Cancelled {
    public void ScriptMain(IScriptInterface bot) {
        bot.Events.ScriptStopping += error => { bot.Map.Jump("r2", "Left"); bot.Log("cleanup finished"); return true; };
        bot.Log("ready to stop");
        try { bot.Sleep(20000); }
        finally { Thread.Sleep(1500); bot.Log("script unwound"); }
        bot.Log("still running");
    }
}
"#;
    let (outcome, logs, sent) =
        Fake::start(|_, _| {}).run_with(source, &cancel, Default::default(), move |text| {
            if text == "ready to stop" {
                signal.cancel();
            }
        });
    assert_eq!(outcome, Outcome::Cancelled, "{logs:?}");
    let position = |line: &str| logs.iter().position(|s| s == line);
    assert!(
        matches!(
            (position("script unwound"), position("cleanup finished")),
            (Some(unwound), Some(cleanup)) if unwound < cleanup
        ),
        "{logs:?}"
    );
    assert!(!logs.contains(&"still running".into()), "{logs:?}");
    assert!(
        sent.iter().any(|m| m.contains("%moveToCell%5%r2%Left%")),
        "{sent:?}"
    );
}

#[test]
#[ignore = "run with npm run skua:test"]
fn options_accept_names_and_group_names_without_splitting_values() {
    let source = r#"
using Skua.Core.Interfaces;
using Skua.Core.Options;
public class Configured {
    public string OptionsStorage = "fixture";
    public List<IOption> Options = new() { new Option<string>("Name", "default", "example", transient: true) };
    public string[] MultiOptions = new[] { "Group" };
    public List<IOption> Group = new() { new Option<string>("Other", "default", "example", transient: true) };
    public void ScriptMain(IScriptInterface bot) { bot.Log($"{bot.Config!.Get<string>("Name")} {bot.Config.Get<string>("Group", "Other")}"); }
}
"#;
    let args = [
        ("Name".into(), json!("first=value")),
        ("Group:Other".into(), json!("second:value")),
    ]
    .into_iter()
    .collect();
    let (outcome, logs, _) =
        Fake::start(|_, _| {}).run_with(source, &Cancel::default(), args, |_| {});
    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert!(
        logs.contains(&"first=value second:value".into()),
        "{logs:?}"
    );
}

#[test]
#[ignore = "run with npm run skua:test"]
fn script_options_list_and_save_without_running_the_script() {
    let dir = Dir::new();
    let storage = format!("settings-{}", std::process::id());
    let path = dir.script(
        &r#"
using Skua.Core.Interfaces;
using Skua.Core.Options;
public enum Pick { First_One, Second }
public class Configured {
    public string OptionsStorage = "STORAGE";
    public bool DontPreconfigure = true;
    public List<IOption> Options = new() {
        new Option<bool>("Fast", "Go fast", "Skips the slow parts", true),
        new Option<Pick>("Pick", "Pick one", ""),
        new Option<string>("Once", "Once", "", "x", transient: true),
    };
    public string[] MultiOptions = new[] { "Extra_Group" };
    public List<IOption> Extra_Group = new() { new Option<int>("Tries", "Tries", "", 3) };
    public void ScriptMain(IScriptInterface bot) => throw new Exception("ran the script");
}
"#
        .replace("STORAGE", &storage),
    );
    let listed = skua::script_options(&path, &data(), &[]).unwrap();
    assert_eq!(listed.storage.as_deref(), Some(storage.as_str()));
    let values: Vec<_> = listed
        .options
        .iter()
        .map(|o| {
            (
                o.group.as_str(),
                o.name.as_str(),
                o.kind,
                o.value.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        values,
        [
            ("Options", "Fast", Kind::Bool, Some("True")),
            ("Options", "Pick", Kind::Choice, Some("First_One")),
            ("Extra_Group", "Tries", Kind::Number, Some("3")),
        ]
    );
    assert_eq!(listed.options[1].choices, ["First_One", "Second"]);
    let changes = [
        ("Fast".to_owned(), "false".to_owned()),
        ("Pick".to_owned(), "Second".to_owned()),
        ("Extra_Group:Tries".to_owned(), "5".to_owned()),
    ];
    let saved = skua::script_options(&path, &data(), &changes).unwrap();
    assert_eq!(
        saved
            .options
            .iter()
            .map(|o| o.value.as_deref())
            .collect::<Vec<_>>(),
        [Some("False"), Some("Second"), Some("5")]
    );
    let file = data().join("options").join(format!("{storage}.cfg"));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "Options:Fast=False\nOptions:Pick=Second\nExtra_Group:Tries=5\n"
    );
    let wrong = skua::script_options(
        &path,
        &data(),
        &[("Extra_Group:Tries".into(), "many".into())],
    )
    .unwrap_err()
    .to_string();
    assert!(wrong.contains("Tries must be a number"), "{wrong}");
    let missing = skua::script_options(&path, &data(), &[("Once".into(), "y".into())])
        .unwrap_err()
        .to_string();
    assert!(missing.contains("no option Once"), "{missing}");
    let _ = std::fs::remove_file(file);
}

#[test]
#[ignore = "run with npm run skua:test"]
fn core_bots_options_edit_only_the_given_keys_in_the_lowercase_users_file() {
    let user = format!("Player{}", std::process::id());
    let file = data()
        .join("options")
        .join(format!("CBO_Storage({}).txt", user.to_lowercase()));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "Unknown: kept\nPrivateRooms: False\nHuntDelayNr: 100\n",
    )
    .unwrap();
    let changes = [
        ("PrivateRooms".to_owned(), "true".to_owned()),
        ("HuntDelayNr".to_owned(), String::new()),
        ("SoloModeSelect".to_owned(), "Farm".to_owned()),
    ];
    let saved = skua::core_bots_options(&user, &data(), &changes).unwrap();
    let value = |name: &str| {
        saved
            .options
            .iter()
            .find(|o| o.name == name)
            .unwrap()
            .value
            .clone()
    };
    assert_eq!(value("PrivateRooms").as_deref(), Some("True"));
    assert_eq!(value("HuntDelayNr"), None);
    assert_eq!(value("SoloModeSelect").as_deref(), Some("Farm"));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "Unknown: kept\nPrivateRooms: True\nSoloModeSelect: Farm\n"
    );
    let wrong =
        skua::core_bots_options(&user, &data(), &[("SoloModeSelect".into(), "farm".into())])
            .unwrap_err()
            .to_string();
    assert!(wrong.contains("SoloModeSelect must be one of"), "{wrong}");
    let _ = std::fs::remove_file(file);
}

#[test]
#[ignore = "run with npm run skua:test"]
fn core_bots_defaults_match_what_core_bots_uses_for_a_missing_key() {
    let source = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skua/vendor/Scripts/CoreBots.cs"),
    )
    .unwrap();
    let initial = |property: &str| {
        let line = source
            .lines()
            .find(|l| l.contains(&format!(" {property} {{ get; set; }} = ")))
            .unwrap_or_else(|| panic!("CoreBots has no property {property}"));
        let value = line.rsplit(" = ").next().unwrap().trim_end_matches(';');
        match value {
            "true" => "True".to_owned(),
            "false" => "False".to_owned(),
            other => other
                .trim_start_matches("ClassUseMode.")
                .trim_matches('"')
                .to_owned(),
        }
    };
    let user = format!("Nobody{}", std::process::id());
    let listed = skua::core_bots_options(&user, &data(), &[]).unwrap();
    let default = |key: &str| {
        listed
            .options
            .iter()
            .find(|o| o.name == key)
            .unwrap_or_else(|| panic!("no CoreBots row {key}"))
            .default
            .clone()
    };
    let mut keys = vec![
        ("PrivateRooms", "PrivateRooms"),
        ("PublicDifficult", "PublicDifficult"),
        ("BankMiscAC", "BankMiscAC"),
        ("LoggerInChat", "LoggerInChat"),
        ("MessageBoxCheck", "ForceOffMessageboxes"),
        ("RestCheck", "ShouldRest"),
        ("AntiLag", "AntiLag"),
        ("PrivateRoomNr", "PrivateRoomNumber"),
        ("ActionDelayNr", "ActionDelay"),
        ("ExitCombatNr", "ExitCombatDelay"),
        ("HuntDelayNr", "HuntDelay"),
        ("QuestTriesNr", "AcceptandCompleteTries"),
        ("QuestMaxNr", "LoadedQuestLimit"),
        ("StopLocationSelect", "CustomStopLocation"),
    ]
    .into_iter()
    .map(|(key, property)| (key.to_owned(), property.to_owned()))
    .collect::<Vec<_>>();
    for role in ["Solo", "Farm", "Dodge", "Boss"] {
        keys.push((format!("{role}EquipCheck"), format!("{role}GearOn")));
        keys.push((format!("{role}ModeSelect"), format!("{role}UseMode")));
    }
    for (key, property) in keys {
        assert_eq!(default(&key), Some(initial(&property)), "{key}");
    }
    assert!(listed.options.iter().all(|o| o.value.is_none()));
}

#[test]
#[ignore = "run with npm run skua:test"]
fn includes_compile_together_and_errors_surface_before_a_session() {
    let dir = Dir::new();
    std::fs::write(
        dir.0.join("CoreBots.cs"),
        "internal class Included { internal static int Value => 7; }",
    )
    .unwrap();
    let path = dir.script(r#"//cs_include Scripts/CoreBots.cs
using Skua.Core.Interfaces;
public class Includes { public void ScriptMain(IScriptInterface bot) { bot.Log(Included.Value.ToString()); } }
"#);
    assert!(SkuaScript::load(&path, &data(), |_| {}, &Cancel::default()).is_ok());
    std::fs::write(&path, "public class Broken {").unwrap();
    let error = SkuaScript::load(&path, &data(), |_| {}, &Cancel::default())
        .err()
        .unwrap();
    assert!(error.to_string().contains("CS1513"), "{error}");
}

#[test]
#[ignore = "run with npm run skua:test"]
fn a_script_runs_the_library_it_started_with_while_an_update_lands() {
    const RUN: &str = r#"//cs_include Scripts/CoreBots.cs
using Skua.Core.Interfaces;
public class Run {
    public void ScriptMain(IScriptInterface bot) {
        bot.Log(Included.Value);
        bot.Log(File.ReadAllText(Path.Combine(ClientFileSources.SkuaScriptsDIR, "Note.txt")));
        bot.Log(bot.Manager.LoadedScript.Split("/Scripts/").Last());
    }
}
"#;
    let home = Dir::new();
    let publish = |commit: &str, value: &str| {
        let version = home.0.join(".versions").join(commit);
        let root = version.join("Scripts");
        std::fs::create_dir_all(root.join("Farm")).unwrap();
        std::fs::write(version.join(".aqx-pin"), "").unwrap();
        std::fs::write(
            root.join("CoreBots.cs"),
            format!(r#"internal class Included {{ internal static string Value => "{value}"; }}"#),
        )
        .unwrap();
        std::fs::write(root.join("Note.txt"), value).unwrap();
        std::fs::write(root.join("Farm/Run.cs"), RUN).unwrap();
        let link = home.0.join(".Scripts.link");
        std::os::unix::fs::symlink(format!(".versions/{commit}/Scripts"), &link).unwrap();
        std::fs::rename(&link, home.0.join("Scripts")).unwrap();
    };
    publish("aaaaaaa", "one");

    let (outcome, logs, _) =
        Fake::start(|_, _| {}).run_library(&home.0.join("Scripts/Farm/Run.cs"), &home.0, || {
            publish("bbbbbbb", "two")
        });

    assert_eq!(outcome, Outcome::Finished, "{logs:?}");
    assert_eq!(logs, ["one", "one", "Farm/Run.cs"]);

    let built = || std::fs::read_dir(home.0.join("cache")).unwrap().count();
    let load = || {
        SkuaScript::load(
            &home.0.join("Scripts/Farm/Run.cs"),
            &home.0,
            |_| {},
            &Cancel::default(),
        )
        .unwrap()
    };
    load();
    let before = built();
    publish("ccccccc", "two");
    load();
    assert_eq!(built(), before, "an unchanged script reuses its build");
    publish("ddddddd", "three");
    load();
    assert_eq!(built(), before + 1);

    let week_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 3600);
    for build in std::fs::read_dir(home.0.join("cache")).unwrap() {
        std::fs::File::options()
            .write(true)
            .open(build.unwrap().path())
            .unwrap()
            .set_modified(week_ago)
            .unwrap();
    }
    load();
    publish("eeeeeee", "four");
    load();
    assert_eq!(built(), 2, "builds unused for a week are deleted");
    publish("fffffff", "three");
    load();
    assert_eq!(built(), 2, "a build used this week is kept");
}
