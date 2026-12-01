namespace Aqx.Skua;

public sealed class AqxPluginManager : IPluginManager
{
    public List<IPluginContainer> Containers => [];
    public IPluginContainer? GetContainer(string pluginName) => null;
    public IPluginContainer? GetContainer(ISkuaPlugin plugin) => null;
    public IPluginContainer GetContainer<T>() where T : ISkuaPlugin => null!;
    public void Initialize() { }
    public void Unload(string pluginName) { }
    public void Unload(ISkuaPlugin plugin) { }
    [Unsupported] public Exception? Load(string path) => new NotSupportedException("IPluginManager.Load");
}
