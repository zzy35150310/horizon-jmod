package horizon.jmod;

/**
 * 游戏宿主。模组通过它写日志、发消息。onLoad(Host host) 里拿到的就是这个对象。
 */
public final class Host {

    Host() {}

    /** 往游戏日志（latest.log / 控制台）写一行普通信息。 */
    public void log(String message) {
        Bridge.log(0, String.valueOf(message));
    }

    /** 写一行警告。 */
    public void warn(String message) {
        Bridge.log(1, String.valueOf(message));
    }

    /** 写一行错误。 */
    public void error(String message) {
        Bridge.log(2, String.valueOf(message));
    }

    /**
     * 向所有在线玩家广播一条系统消息（也会写进服务器日志和聊天栏）。
     * 成功返回 true。
     */
    public boolean broadcast(String message) {
        return Bridge.broadcast(String.valueOf(message));
    }

    /**
     * 给某个玩家发一条聊天栏消息。
     * playerHi / playerLo 就是 onPlayerJoin 等回调里传进来的那两个 long，原样传回。
     * 成功返回 true。
     */
    public boolean tell(long playerHi, long playerLo, String message) {
        return Bridge.tell(playerHi, playerLo, String.valueOf(message));
    }
}