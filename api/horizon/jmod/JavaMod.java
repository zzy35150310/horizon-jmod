package horizon.jmod;

/**
 * Java 模组接口。
 *
 * <p>写一个 Java 模组只需要：写一个 implements JavaMod 的公开类（必须有无参构造），
 * 按需重写下面的事件方法，编译成 .jar 放进游戏的 jmods 文件夹即可。
 */
public interface JavaMod {

    /** 模组被加载时调用一次，之后 host 一直有效。 */
    default void onLoad(Host host) {}

    /** 服务器（单人世界或专用服）启动完成时调用。 */
    default void onServerStarted() {}

    /** 服务器开始关闭时调用。 */
    default void onServerStopping() {}

    /** 每个服务器 tick 调用一次。20 tick ≈ 1 秒。 */
    default void onTick(long tick) {}

    /** 玩家进服。玩家用 UUID 的高 64 位 / 低 64 位表示，原样传给 Host.tell 即可。 */
    default void onPlayerJoin(long playerHi, long playerLo, String name) {}

    /** 玩家离服。 */
    default void onPlayerLeave(long playerHi, long playerLo, String name) {}

    /** 玩家死亡。cause 是死亡原因，可能是 null。 */
    default void onPlayerDied(long playerHi, long playerLo, String cause) {}
}