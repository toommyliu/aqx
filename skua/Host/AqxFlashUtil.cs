using System.Collections.Concurrent;
using Newtonsoft.Json;
using Skua.Core.Flash;

namespace Aqx.Skua;

public sealed class AqxFlashUtil(Protocol protocol, State state, AqxEvent events) : IFlashUtil
{
    static readonly Dictionary<string, (int Bit, int On)> PreferenceBits = new()
    {
        ["bCloak"] = (0, 0), ["bHelm"] = (1, 0), ["bPet"] = (2, 0), ["bWAnim"] = (3, 0), ["bGoto"] = (4, 0), ["bMusicOn"] = (6, 0), ["bFriend"] = (7, 0),
        ["bParty"] = (8, 0), ["bGuild"] = (9, 0), ["bWhisper"] = (10, 0), ["bTT"] = (11, 0), ["bFBShare"] = (12, 1), ["bDuel"] = (13, 0), ["bProf"] = (18, 0),
    };
    System.Collections.Immutable.ImmutableDictionary<long, System.Collections.Immutable.ImmutableHashSet<int>> favorites = System.Collections.Immutable.ImmutableDictionary<long, System.Collections.Immutable.ImmutableHashSet<int>>.Empty;
    public event FlashCallHandler? FlashCall { add => events.FlashCall += value; remove => events.FlashCall -= value; }
    public void InitializeFlash() { }
    public void Dispose() { }
    public string? Call(string function, params object[] args)
    {
        object? value;
        try { value = Read(function, args); }
        catch (NotSupportedException) { return null; }
        return value is null ? null : JsonConvert.SerializeObject(value);
    }
    public T? Call<T>(string function, params object[] args) => (T?)Call(function, typeof(T), args);
    public object? Call(string function, Type type, params object[] args)
    {
        string? json = Call(function, args);
        return type == typeof(string) ? json : json is null ? (type.IsValueType ? Activator.CreateInstance(type) : null) : JsonConvert.DeserializeObject(json, type);
    }
    [Unsupported] public object FromFlashXml(XElement el) => throw new NotSupportedException("IFlashUtil.FromFlashXml");
    public IFlashObject<T> CreateFlashObject<T>(string path) => path == "world.actions.active"
        ? new FlashObject<T>(Link(new SkillArray()), this)
        : throw new NotSupportedException($"IFlashUtil.CreateFlashObject {path}");
    abstract record SkillLink;
    sealed record SkillArray() : SkillLink;
    sealed record SkillEntry(int Index) : SkillLink;
    sealed record SkillTime(int Index) : SkillLink;
    sealed record SkillLength() : SkillLink;
    readonly ConcurrentDictionary<int, SkillLink> skillLinks = new();
    int nextLink;
    int Link(SkillLink link) { int id = Interlocked.Increment(ref nextLink); skillLinks[id] = link; return id; }
    object LinkValue(int id) => skillLinks[id] switch
    {
        SkillArray => IScriptInterface.Instance.Player.Skills ?? [],
        SkillEntry entry => ActiveSkill(entry.Index)!,
        SkillTime time => Slot(time.Index) is { } slot ? (long)(state.Combat.SkillTiming?.GetValueOrDefault(slot)?.LastUse ?? 0) : 0L,
        SkillLength => state.Me?.Skills.Length ?? 0,
        _ => throw new NotSupportedException("IFlashUtil skill link")
    };
    int ChildLink(int id, string path) => (skillLinks[id], path) switch
    {
        (SkillArray, "length") => Link(new SkillLength()),
        (SkillEntry entry, "ts") => Link(new SkillTime(entry.Index)),
        _ => throw new NotSupportedException($"IFlashUtil skill child {path}")
    };
    object? SetLinkValue(int id, object value)
    {
        if (skillLinks[id] is not SkillTime time) throw new NotSupportedException("IFlashUtil skill value");
        long at = Convert.ToInt64(value);
        if (Slot(time.Index) is { } slot) protocol.Call(new SetSkillLastUseCall(slot, at));
        return null;
    }
    object? DestroyLink(int id) { skillLinks.TryRemove(id, out _); return null; }
    object? Read(string function, object[] args) => (function, args) switch
    {
        ("lnkGetValue", [int id]) => LinkValue(id),
        ("lnkGetChild", [int id, string path]) => ChildLink(id, path),
        ("lnkGetArray", [int id, int index]) => Link(new SkillEntry(index)),
        ("lnkSetValue", [int id, object value]) => SetLinkValue(id, value),
        ("lnkDestroy", [int id]) => DestroyLink(id),
        ("getGameObject" or "getGameObjectS", [string path]) => GameObject(path),
        ("getGameObjectKey", ["world.actions.active", string key]) when int.TryParse(key, out int index) => ActiveSkill(index),
        ("jumpCorrectRoom", [string cell, string pad, false, bool clientOnly]) => Fire(new JumpCall(cell, pad, clientOnly)),
        ("walkTo", [int x, int y, 8]) => Fire(new WalkCall(x, y)),
        ("setGameObject", ["litePreference.data.favs", object value]) => SetFavorites(value),
        ("setGameObject", ["world.questTree", IDictionary<string, object?> { Count: 0 }]) => Fire(new ForgetQuestsCall()),
        ("setGameObject" or "setGameObjectKey", _) => null,
        ("isFavoriteItem", [int id]) => Volatile.Read(ref favorites).GetValueOrDefault(state.Me?.CharId ?? 0)?.Contains(id) == true,
        ("rejectExcept", [string names]) => ((AqxDrop)IScriptInterface.Instance.Drops).RejectOffers(names.Split(',')),
        ("getUnmetPurchaseRequirements", [int id, int listing, int quantity]) => IScriptInterface.Instance.Shops.GetUnmetPurchaseRequirements(new ShopItem { ID = id, ShopItemID = listing }, quantity),
        ("inventoryHasSpaceFor", [string item, int quantity, bool purchase]) => InventorySpace(item, quantity, purchase, null),
        ("inventoryHasSpaceFor", [string item, int quantity, bool purchase, string outgoing]) => InventorySpace(item, quantity, purchase, outgoing),
        ("callGameFunction0", ["world.toggleMonsters" or "world.toggleQuestLog"]) => null,
        ("callGameFunction0", ["world.myAvatar.isEmailVerified"]) => state.Me?.EmailVerified ?? false,
        ("callGameFunction", ["sfc.sendString" or "sfc.sendJson" or "sfc.sendXml", string packet]) => SendPacket(packet),
        ("callGameFunction", ["world.loadMap" or "world.myAvatar.addItem", _]) => null,
        ("callGameFunction", ["toggleItemEquip", IDictionary<string, object?> item]) => Act(new EquipCall(Convert.ToInt64(item["ItemID"]))),
        ("callGameFunction", ["world.testAction", IDictionary<string, object?> skill]) => UseSkill(Convert.ToInt32(skill["slot"])),
        ("callGameFunction", ["world.abandonQuest", int quest]) => Act(new AbandonCall(quest)),
        ("callGameFunction", ["world.maximumQuestTurnIns", int quest]) => MaximumTurnIns(quest),
        ("callGameFunction", ["world.showQuests", string ids, string _]) => LoadQuests(ids),
        ("callGameFunction", ["world.acceptQuest", int quest]) => IScriptInterface.Instance.Quests.Accept(quest),
        ("callGameFunction", ["world.isQuestInProgress", int quest]) => IScriptInterface.Instance.Quests.IsInProgress(quest),
        ("callGameFunction", ["world.tryQuestComplete", int quest, int reward, bool special]) => IScriptInterface.Instance.Quests.Complete(quest, reward, special),
        ("callGameFunction", ["world.tryQuestComplete", int quest, int reward, bool special, int times]) => Act(new CompleteCall(quest, reward < 0 ? null : reward, times, special)),
        ("callGameFunction", ["loaderInfo.applicationDomain.hasDefinition", "InvCat"]) => true,
        ("callGameFunction", ["loaderInfo.applicationDomain.getDefinition", "InvCat"]) => new { MISC_SLOTS = state.Me?.BagSlots ?? 0, MISC_TYPES = new[] { "Item", "Note", "Quest Item", "Resource" } },
        ("callGameFunction", ["world.myAvatar.getCPByID", int id]) => state.Inventory.ById.GetValueOrDefault(id)?.Qty ?? -1,
        ("callGameFunction", ["world.myAvatar.getRep", int id]) => state.Factions.FirstOrDefault(f => f.Id == id)?.Rep ?? 0,
        ("callGameFunction", ["world.getQuestValue", int slot]) => QuestValue(slot),
        ("callGameFunction", ["world.getAchievement", string field, int index]) => Achievement(field, index),
        ("callGameFunction", ["world.maximumShopBuys", object item]) => MaximumShopBuys(item),
        ("callGameFunction", ["world.sendLoadShopRequest", int shop]) => Act(new LoadShopCall(shop)),
        ("callGameFunction", ["world.sendBuyItemRequestWithQuantity", IDictionary<string, object?> item]) => Act(new BuyCall(Convert.ToInt64(item["ShopItemID"]), Convert.ToUInt32(item["iQty"]))),
        ("canUseSkill", [int slot]) => CanUseSkill(slot),
        ("canUseSkill", [int slot, bool ignoreTarget]) => CanUseSkill(slot, ignoreTarget),
        ("useSkill", [int slot]) => UseSkill(slot),
        ("skillCooldownRemaining", [int slot]) => Cooldown(slot),
        ("globalCooldownRemaining", []) => Remaining(state.Combat.GlobalCooldown),
        ("availableMonsters", []) => state.Room?.Monsters.Where(m => m.Cell == state.Room.Cell).Select(m => m.ToScript()),
        ("isNull", [string path]) => GameObject(path) is null,
        ("getArrayObject", ["world.actions.active", int slot]) => ActiveSkill(slot),
        _ => throw new NotSupportedException($"IFlashUtil.Call {function}")
    };
    object? GameObject(string path) => path switch
    {
        "world.partyMembers" => state.Me?.Party.Members ?? [],
        "world.partyOwner" => state.Me?.Party.Owner ?? "",
        "world.myAvatar.dataLeaf" => state.Me is { } me ? new { intMP = me.Mp, sta = new Dictionary<string, double?> { ["$cmc"] = me.ManaRate } } : null,
        _ when path.StartsWith("uoPref.") => PreferenceBits.TryGetValue(path[7..], out var preference) ? Achievement("ia1", preference.Bit) == preference.On : null,
        _ when path.StartsWith("world.lock.") => state.Combat.ActionLocks?.GetValueOrDefault(path[11..]) is { } action ? new { TS = action.Used ?? 0, CD = action.Cooldown } : null,
        _ when path.StartsWith("world.invTree.") => InventoryTree(path[14..]),
        _ when path.StartsWith("world.uoTree.") => PlayerTree(path[13..]),
        _ when path == "world.shopinfo" || path.StartsWith("world.shopinfo.") => ShopObject(path[14..].TrimStart('.')),
        "world.myAvatar.objData.strEmail" => null,
        "world.myAvatar.objData.dCreated" => Created(),
        "world.myAvatar.objData.strGender" => state.Me?.Gender,
        "ui.mcPopup.currentLabel" => "",
        "ui.monsterIcon.redX.visible" => false,
        "world.myAvatar.objData.guild.Name" => "",
        "world.myAvatar.objData.CharID" => state.Me?.CharId,
        "world.myAvatar.objData.intAQ" => state.Me?.Aq ?? 0,
        "sfc.myUserName" => state.Me?.Name.ToLowerInvariant() ?? "",
        "world.myAvatar.objData.iUpgDays" => state.Me?.MemberDays ?? -1,
        "world.myAvatar.objData.intLevel" => state.Me?.InjectedLevel ?? state.Me?.Level,
        "world.myAvatar.objData.intGold" => state.Me?.Gold,
        "world.myAvatar.objData.intCoins" => state.Me?.Coins,
        "world.myAvatar.objData.iBagSlots" => state.Me?.BagSlots,
        "world.myAvatar.objData.iBankSlots" => state.Me?.BankSlots,
        "world.myAvatar.objData.iHouseSlots" => state.Me?.HouseSlots,
        "world.myAvatar.objData.iBoostCP" => Boost("class_points"),
        "world.myAvatar.objData.iBoostXP" => Boost("xp"),
        "world.myAvatar.objData.iBoostG" => Boost("gold"),
        "world.myAvatar.objData.iBoostRep" => Boost("rep"),
        "world.myAvatar.objData.strClassName" => state.Me?.ClassName ?? "",
        "world.strMapName" => state.Room?.MapName ?? "",
        "world.myAvatar.pMC.x" => state.Room?.X,
        "world.myAvatar.pMC.y" => state.Room?.Y,
        "world.strMapFileName" => state.Room?.File ?? "",
        "world.questTree" => state.Quests.ScriptTree.ToDictionary(q => q.ID),
        "cDropsUI.invTree" => ((AqxDrop)IScriptInterface.Instance.Drops).VisibleOffers,
        "world.myAvatar.items" => state.Inventory.InventoryItems,
        "world.myAvatar.houseitems" => state.Inventory.HouseItems,
        "world.bankinfo.items" => state.Bank?.ScriptItems,
        _ => throw new NotSupportedException($"IFlashUtil game object {path}")
    };
    object? ShopObject(string path)
    {
        if (state.Shop is not { } shop) return null;
        return path switch
        {
            "" => new { ShopID = shop.Id, sName = shop.Name, bUpg = shop.Member, bLimited = shop.Limited, sMap = string.Join(',', shop.Maps), iIndex = shop.Index, sField = shop.Field, reqItems = shop.RequiredItem, items = shop.RawItems },
            "iIndex" => shop.Index,
            "sField" => shop.Field,
            "reqItems" => shop.RequiredItem,
            "ShopID" => shop.Id,
            "sName" => shop.Name,
            "bUpg" => shop.Member,
            "bLimited" => shop.Limited,
            "sMap" => string.Join(',', shop.Maps),
            "items" => shop.RawItems,
            _ => null
        };
    }
    int MaximumShopBuys(object item)
    {
        var value = Newtonsoft.Json.Linq.JObject.FromObject(item);
        return ((AqxShop)IScriptInterface.Instance.Shops).MaximumBuys(value.ToObject<ShopItem>()!, value["turnin"] is { Type: not Newtonsoft.Json.Linq.JTokenType.Null });
    }
    object? SetFavorites(object value)
    {
        var parsed = JsonConvert.DeserializeObject<Dictionary<long, int[]>>(JsonConvert.SerializeObject(value))!;
        Volatile.Write(ref favorites, System.Collections.Immutable.ImmutableDictionary.ToImmutableDictionary(parsed, p => p.Key, p => System.Collections.Immutable.ImmutableHashSet.ToImmutableHashSet(p.Value)));
        return null;
    }
    bool InventorySpace(string item, int quantity, bool purchase, string? outgoing)
    {
        ItemBase parsed = purchase ? JsonConvert.DeserializeObject<ShopItem>(item)! : JsonConvert.DeserializeObject<InventoryItem>(item)!;
        return ((AqxInventory)IScriptInterface.Instance.Inventory).HasSpaceFor(parsed, quantity, outgoing is null ? null : JsonConvert.DeserializeObject<InventoryItem>(outgoing));
    }
    object? InventoryTree(string path)
    {
        string[] parts = path.Split('.', 2);
        if (!long.TryParse(parts[0], out long id) || !state.Inventory.ById.TryGetValue(id, out var item) || parts.Length < 2) return null;
        return parts[1] switch
        {
            "sDesc" => item.Details.Description,
            "iLvl" => item.Details.Level,
            "iCost" => item.Details.Cost,
            "iHrs" => item.Details.Hours,
            "iQSindex" => item.Details.QuestSlot,
            "iQSvalue" => item.Details.QuestValue,
            "sQuest" => item.Details.Quest,
            "iEnh" or "EnhID" => item.Enhancement?.Id ?? 0,
            "EnhLvl" => item.Enhancement?.Level ?? 0,
            "ProcID" => item.Enhancement?.ProcId ?? 0,
            "sLink" => item.Link,
            "sFile" => item.File,
            "sIcon" => "",
            "sES" => item.Slot,
            "sMeta" => item.Meta,
            _ => throw new NotSupportedException($"IFlashUtil game object world.invTree.{path}")
        };
    }
    object? PlayerTree(string path)
    {
        string[] parts = path.Split('.', 2);
        if (parts.Length < 2 || state.Room?.Players.FirstOrDefault(p => p.Name.Equals(parts[0], StringComparison.OrdinalIgnoreCase)) is not { } player) return null;
        return parts[1] switch
        {
            "intHP" => player.Hp,
            "intHPMax" => player.MaxHp,
            _ => throw new NotSupportedException($"IFlashUtil game object world.uoTree.{path}")
        };
    }
    string? Created()
    {
        if (!DateTime.TryParse(state.Me?.Created, System.Globalization.CultureInfo.InvariantCulture, System.Globalization.DateTimeStyles.AssumeLocal, out var at)) return null;
        var offset = TimeZoneInfo.Local.GetUtcOffset(at);
        return string.Create(System.Globalization.CultureInfo.InvariantCulture, $"{at:ddd MMM d HH:mm:ss} GMT{(offset < TimeSpan.Zero ? '-' : '+')}{offset:hhmm} {at:yyyy}");
    }
    int Boost(string kind) => state.Me?.Boosts.GetValueOrDefault(kind) is { } at ? (int)Math.Max(0, ((long)at - DateTimeOffset.UtcNow.ToUnixTimeMilliseconds()) / 1000) : 0;
    object? ActiveSkill(int slot)
    {
        if (slot < 0 || state.Me is not { } me || slot >= me.Skills.Length) return null;
        var skill = me.Skills[slot];
        var action = Newtonsoft.Json.Linq.JObject.FromObject(skill.ToScript((long)(state.Combat.SkillTiming?.GetValueOrDefault(skill.Slot)?.LastUse ?? 0)));
        action["slot"] = slot;
        action["ref"] = skill.Slot;
        action["tgt"] = skill.Target switch { "self" => "s", "friendly" => "f", _ => "h" };
        action["skillLock"] = skill.SkillLock;
        return action;
    }
    string? Slot(int index) => state.Me?.Skills.ElementAtOrDefault(index)?.Slot;
    bool CanUseSkill(int index, bool ignoreTarget = false)
    {
        if (state.Me is not { } me || index < 0 || index >= me.Skills.Length) return false;
        var skill = me.Skills[index];
        var readiness = state.Combat.Readiness.GetValueOrDefault(skill.Slot);
        if (readiness is null || (readiness.Kind != "ready" && !(readiness.Kind == "at" && Remaining(readiness.At) == 0))) return false;
        if (skill.Slot == "i1" && me.ItemSlot is null) return false;
        if (!ignoreTarget && skill.Target is not ("self" or "friendly") && !(((AqxCombat)IScriptInterface.Instance.Combat).SelectedTarget is { Kind: "monster" } target && state.Room?.MonstersById.GetValueOrDefault(target.Id)?.Hp > 0)) return false;
        return true;
    }
    static int Remaining(ulong? at) => at is { } deadline ? (int)Math.Clamp((long)deadline - DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(), 0, int.MaxValue) : 0;
    int Cooldown(int index) => Slot(index) is { } slot ? Remaining(state.Combat.SkillTiming?.GetValueOrDefault(slot)?.Cooldown) : 0;
    bool UseSkill(int index) => Slot(index) is { } slot && CanUseSkill(index, true) && (slot == "aa" ? AutoAttack() : Act(new UseSkillCall(slot, ((AqxCombat)IScriptInterface.Instance.Combat).SelectedTarget)));
    static bool AutoAttack() => IScriptInterface.Instance.Combat is AqxCombat combat && (combat.SelectedTarget is { Kind: "monster" } target ? combat.Attack((int)target.Id) : combat.Attack("*"));
    bool Act(Request request) { try { protocol.Call(request); return true; } catch (InvalidOperationException) { return false; } }
    object? Fire(Request request) { Act(request); return null; }
    int QuestValue(int slot)
    {
        var strings = state.Me?.Quests.Strings;
        int group = slot / 100, index = slot % 100;
        if (slot < 0 || strings is null || group >= strings.Value.Length || index < 0 || strings.Value[group] is not { } text || index >= text.Length) return -1;
        char value = char.ToUpperInvariant(text[index]);
        return value <= '9' ? value - '0' : value - 'A' + 10;
    }
    int Achievement(string field, int index) => index is < 0 or > 31 || state.Me?.Quests.Achievements.TryGetValue(field, out _) != true ? -1 : (int)((state.Me.Quests.Achievements[field] >> index) & 1);
    int MaximumTurnIns(int quest)
    {
        if (!state.Quests.Definitions.TryGetValue(quest, out var definition)) return 0;
        int most = -1;
        foreach (var item in definition.TurnIn)
        {
            var held = state.Inventory.ById.GetValueOrDefault(item.Id);
            int qty = (held?.Qty ?? 0) + state.Temp.Where(i => i.Id == item.Id).Sum(i => i.Qty);
            if (qty < item.Qty || held?.Equipped == true) return 0;
            int sets = qty / Math.Max(1, item.Qty);
            if (most == -1 || sets < most) most = sets;
        }
        return Math.Min(most, 250);
    }
    bool LoadQuests(string ids) { IScriptInterface.Instance.Quests.Load(ids.Split(',').Select(int.Parse).ToArray()); return true; }
    object? SendPacket(string packet) { protocol.Call(new SendCall(packet)); return null; }
}
