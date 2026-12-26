import horizon.jmod.Host;
import horizon.jmod.JavaMod;

/**
 * 示例 Java 模组：进服打招呼、每 100 tick 写日志、广播一条消息。
 *
 * 编译 + 打包（在项目根目录执行）：
 *   ./build_jmod.sh
 */
public class HelloMod implements JavaMod {

    private Host host;
    private int players = 0;

    @Override
    public void onLoad(Host host) {
        this.host = host;
        host.log("HelloMod：Java 模组被加载了！");
    }

    @Override
    public void onServerStarted() {
        host.log("HelloMod：服务器已启动");
        host.broadcast("[Hello Java Mod] Java 语言模组加载成功！");
    }

    @Override
    public void onServerStopping() {
        host.log("HelloMod：服务器要关闭了，再见");
    }

    @Override
    public void onTick(long tick) {
        if (tick > 0 && tick % 100 == 0) {
            host.log("HelloMod：服务器已经跑了 " + tick + " 个 tick");
        }
    }

    @Override
    public void onPlayerJoin(long playerHi, long playerLo, String name) {
        players++;
        host.log("HelloMod：玩家 " + name + " 进入了游戏（当前 " + players + " 人）");
        host.tell(playerHi, playerLo, "欢迎 " + name + "！这条消息来自 Java 模组");
    }

    @Override
    public void onPlayerLeave(long playerHi, long playerLo, String name) {
        players--;
        host.log("HelloMod：玩家 " + name + " 离开了游戏");
    }

    @Override
    public void onPlayerDied(long playerHi, long playerLo, String cause) {
        host.log("HelloMod：一名玩家死亡了，原因：" + (cause == null ? "未知" : cause));
    }
}