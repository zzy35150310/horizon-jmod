# horizon-jmod — 让 Horizon 运行 Java 语言模组

让 [Horizon](https://playhorizon.dev)（用 Rust 重写的 Minecraft 26.4.1）加载并运行**用 Java 语言写的模组**。

Horizon 的原生模组只能是 Rust（启动器会在你的电脑上把 Rust 源码编译进游戏）。这个项目的做法是：用一个 Rust 原生模组当**加载器**，启动时用 JNI 在游戏进程里拉起本机 JDK 的 Java 虚拟机（JVM），再把它 `jmods/` 文件夹里的每个 `.jar`（用 Java 写的模组）加载进去，通过一套纯 Java 的接口（`horizon.jmod.JavaMod` / `Host`）把游戏钩子转发给 Java 代码。

```
游戏 (Rust)
  └─ horizon_jmod（Rust 原生模组 = 加载器，libhorizon_jmod.dylib）
        │  dlopen libjvm + JNI_CreateJavaVM → 启动 JVM
        ▼
   <游戏目录>/jmods/xxx.jar（Java 模组，实现 horizon.jmod.JavaMod）
        ▲
        │  Host.log / broadcast / tell 通过 JNI 回调 Rust，再调用游戏的 ServerHost
```

和 C 加载器（[horizon-cmod](https://github.com/zzy35150310/horizon-cmod)）的区别：C 加载器是 `dlopen` 一堆 C 动态库；Java 加载器是**在游戏里启动一个 JVM**，加载 `.jar`。

## 已实测

在 macOS (arm64) + Horizon nightly `0342a42` 上实际编译并跑通（单人世界和离线专用服都测了）：

- 加载器启动 JVM、加载 `hello.jar`，`onLoad` / `onServerStarted` / `onTick` / `onPlayerJoin` / `onPlayerLeave` / `onServerStopping` 全部触发；
- Java 代码调 `host.broadcast(...)` 写进服务器日志，调 `host.tell(...)` 玩家聊天栏真的收到了消息（`欢迎 Player03824！这条消息来自 Java 模组`）；
- 离线专用服（`horizon-server`，`online_mode = false`）里也加载成功，玩家进服时收到了 Java 模组发的欢迎语。

日志见 [`evidence/test_run_log.txt`](evidence/test_run_log.txt)，截图见 [`evidence/jmod_ingame.png`](evidence/jmod_ingame.png) 和 [`evidence/offline_server_join.png`](evidence/offline_server_join.png)。

## 怎么用（只看这一节就够）

### 1. 装模组：把 `.jar` 扔进 `jmods` 文件夹

| 你从哪启动游戏 | `jmods` 文件夹在哪 |
|---|---|
| 双击桌面 `Horizon离线版.command` | `~/Downloads/horizon-mc/game/jmods/` |
| 从 Horizon 启动器（App）进 | `~/Library/Application Support/horizon/jmods/` |
| 离线专用服 | `~/Library/Application Support/horizon-launcher/servers/server/jmods/` |

把别人给你的或你自己编译的 `.jar` 直接复制进去，**重启游戏**就生效（不支持热加载）。一次可以放多个 jar，加载器按文件名顺序全部加载，某个 jar 坏了只跳过它，不影响别的。

> 加载器还需要一个 JDK：上面三个目录里已经放了 `jdk` 软链接指向 `~/Downloads/horizon-mc/jdk-25.0.5.1+2/Contents/Home`。如果换电脑/换目录，把 JDK 文件夹放到游戏目录里改名 `jdk`，或者设置环境变量 `HORIZON_JAVA_HOME=<JDK目录>` 就行。加载器也会自己找 `JAVA_HOME`、`/usr/libexec/java_home`、`/Library/Java/JavaVirtualMachines`、Homebrew 的 openjdk。

### 2. 看效果：搜日志里的 `[horizon_jmod]`

启动游戏的终端窗口里会打印（双击 `Horizon离线版.command` 时游戏输出就在终端里）：

```
[horizon_jmod][信息] Java 模组文件夹：/Users/zzy/Downloads/horizon-mc/game/jmods
[horizon_jmod][信息] JVM 已启动（JDK：.../jdk，libjvm：.../libjvm.dylib）
[horizon_jmod][Java 信息] HelloMod：Java 模组被加载了！
[horizon_jmod][信息] 已加载 Java 模组：hello v0.1.0（.../jmods/hello.jar）
[horizon_jmod][信息] Java 模组加载完成，共 1 个
[horizon_jmod][Java 信息] HelloMod：玩家 xxx 进入了游戏（当前 1 人）
```

离线服的日志在 `~/Library/Application Support/horizon-launcher/servers/server/logs/latest.log`。

模组里的 `host.log(...)` 会打成 `[horizon_jmod][Java 信息] 你的内容`；`host.broadcast(...)` 会进服务器日志和聊天栏；`host.tell(...)` 只给某个玩家发聊天栏消息。

### 3. 什么都不放会怎样

`jmods` 文件夹是空的（或没有 jar）时，加载器**不会启动 JVM**，只打印一行“没有 .jar 文件”，完全不占内存。

## 写一个自己的 Java 模组

写一个类，`implements horizon.jmod.JavaMod`，按需重写事件方法，必须有一个公开无参构造函数。

```java
import horizon.jmod.Host;
import horizon.jmod.JavaMod;

public class HelloMod implements JavaMod {
    private Host host;

    @Override
    public void onLoad(Host host) {
        this.host = host;
        host.log("HelloMod：Java 模组被加载了！");
    }

    @Override
    public void onServerStarted() {
        host.broadcast("[Hello Java Mod] Java 语言模组加载成功！");
    }

    @Override
    public void onPlayerJoin(long playerHi, long playerLo, String name) {
        host.tell(playerHi, playerLo, "欢迎 " + name + "！");
    }

    @Override
    public void onTick(long tick) {
        if (tick % 100 == 0) host.log("已经跑了 " + tick + " tick");
    }
}
```

### `JavaMod` 的全部事件（不重写就什么都不做）

| 方法 | 什么时候调用 |
|---|---|
| `onLoad(Host host)` | 模组被加载时一次，`host` 之后一直有效 |
| `onServerStarted()` | 服务器（单人世界或专用服）启动完成 |
| `onServerStopping()` | 服务器开始关闭 |
| `onTick(long tick)` | 每个服务器 tick 一次，20 tick ≈ 1 秒 |
| `onPlayerJoin(long hi, long lo, String name)` | 玩家进服 |
| `onPlayerLeave(long hi, long lo, String name)` | 玩家离服 |
| `onPlayerDied(long hi, long lo, String cause)` | 玩家死亡，`cause` 可能是 `null` |

### `Host` 能干什么

| 方法 | 作用 |
|---|---|
| `host.log(文字)` / `host.warn(文字)` / `host.error(文字)` | 往游戏日志写一行（终端和 latest.log 能看到） |
| `host.broadcast(文字)` | 给所有在线玩家广播系统消息（返回 `boolean`） |
| `host.tell(hi, lo, 文字)` | 给某个玩家发聊天栏消息（`hi/lo` 就是回调里传进来的那两个 `long`，原样传回） |

> 玩家用 `(hi, lo)` 两个 `long` 表示（Horizon 的玩家 UUID 是 128 位，拆成高 64 位 + 低 64 位）。

### 编译和打包

在这个项目目录里：

```bash
# 1. 编译 Java API + 所有 jmods/*/*.java，自动打包成 jmods/<文件夹名>.jar
./build_jmod.sh

# 2. 复制到游戏目录的 jmods/（默认两个游戏目录都复制）
./install.sh
```

只重新打某一个模组：`./build_jmod.sh hello`。

不想用脚本手动来的话：

```bash
JAVA_HOME=~/Downloads/horizon-mc/jdk-25.0.5.1+2/Contents/Home
$JAVA_HOME/bin/javac --release 17 -cp horizon-jmod-api.jar -d build/mymod jmods/mymod/*.java
$JAVA_HOME/bin/jar --create --file jmods/mymod.jar \
  --manifest build/manifest-mymod.txt -C build/mymod .
```

`manifest-mymod.txt` 内容（`Horizon-JMod` 是入口类的完整类名，比如 `com.foo.MyMod`）：

```
Manifest-Version: 1.0
Horizon-JMod: HelloMod
Implementation-Title: hello
Implementation-Version: 0.1.0
```

**入口类的三种写法**（任选其一，加载器按顺序找）：

1. `MANIFEST.MF` 里的 `Horizon-JMod: 完整类名`；
2. jar 根目录放一个 `horizon-jmod.txt`，第一行写完整类名；
3. 都不写：加载器扫描 jar 里所有类，用第一个 `implements JavaMod` 的具体类。

一个模组有多个类（内部类、辅助类）没问题，它们在同一个 jar 里，由模组自己的类加载器加载。

### Java 版本

Java API 和示例模组用 `--release 17` 编译，JDK 17 及以上都能跑（本机测试用的是 JDK 25）。不建议用比 17 更老的 JDK。

## 目录结构

```
horizon-jmod/
├── api/horizon/jmod/         Java 侧接口源码
│   ├── JavaMod.java          模组接口（写模组只需要看这个 + Host）
│   ├── Host.java             宿主动作：log / broadcast / tell
│   └── Bridge.java           加载器和模组的桥（JVM 里加载 jar、分发事件、回调原生方法）
├── jmods/hello/HelloMod.java 示例 Java 模组
├── build_jmod.sh             编译 Java API + 所有模组 → jmods/*.jar，并生成 loader/src/bridge_classes.rs
├── install.sh                一键：编译 Java 模组 → 复制 jar 到游戏目录 →（可选）重编 Rust 加载器
├── tools/gen_bridge_rs.py    把 Bridge/Host/JavaMod 的 .class 字节码转成 Rust 源码嵌进加载器
├── loader/                   Rust 原生模组（加载器）源码
│   ├── horizon-mod.toml      模组清单（含 [native] 版本钉子）
│   ├── Cargo.toml            只依赖 SDK 里的 horizon-mod-api
│   └── src/lib.rs            启动 JVM + JNI 调用 + 钩子转发
└── evidence/                 实测日志和截图
```

## 更新

| 改了什么 | 要做的事 |
|---|---|
| Java 模组代码（`jmods/*/*.java`） | `./build_jmod.sh` 然后 `./install.sh`（不用重编 Rust） |
| Java API（`api/horizon/jmod/*.java`） | `./build_jmod.sh` 会重新生成 `bridge_classes.rs`，再 `./install.sh --loader` |
| Rust 加载器（`loader/src/lib.rs`） | `./install.sh --loader` |
| Horizon 更新了版本 | 改 `loader/horizon-mod.toml` 里 `[native]` 的 `game`、`horizon`、`mixins` 三行，再 `./install.sh --loader` |

`[native]` 的三行锁死了 Horizon 的精确版本：原生模组接口还是实验性的，Horizon 一换 commit 旧加载器就不能用，必须按新版本重编一次。

## 加更多钩子

现在转发了 7 个钩子。加新钩子要同时改三处：

1. `api/horizon/jmod/JavaMod.java` 加事件方法，`Bridge.java` 加 `dispatchXxx`；
2. `loader/src/lib.rs`：`start_jvm` 里 `lookup` 出新方法 id，`impl Hooks for Mod` 里对应钩子调用 `dispatch_*`（SDK 里有 100+ 个钩子：`break_block`、`player_chat`、`player_move` 等，看 `crates/horizon-mod-vocab/generated/mod_api_generated.rs`）；
3. `./build_jmod.sh && ./install.sh --loader`。

## 限制与注意事项

1. **没有沙箱**：Java 模组和游戏在同一个进程里，但 JVM 自己是带内存保护的，Java 代码里的普通异常（空指针、数组越界）会被兜住并打日志，不会把游戏弄崩；`System.exit()` 这种就除外了。
2. **一个 JVM 全局**：所有 Java 模组共享同一个 JVM（`-Xmx256m`，可以用环境变量 `HORIZON_JAVA_OPTS` 追加参数，比如 `-Xmx512m`）。tick 钩子跑在服务器线程上，别在里面 `Thread.sleep` 或死循环。
3. **只作用于服务器那一端**：和 C 模组一样，钩子是服务器钩子；单人世界 = 内置服务器，多人游戏时只有开着服务器的那一端（主机/专用服）的 Java 模组生效，客户端不用装。
4. **每次启动重新加载**：改完 jar 要重启游戏/服务器，不支持热重载。
5. **版本锁死**：原生模组绑定 Horizon 的精确 commit，Horizon 一更新就得重编加载器。
6. **不适合上官方模组仓库**：官方仓库会人工审核原生模组源码，“运行时启动 JVM 加载任意第三方 jar”基本过不了审；自用 / 自行分发没问题。
7. **平台**：只在 macOS arm64 上实测过。Linux / Windows 的 `libjvm` 查找和加载代码已经写好但未验证，Windows 上需要本机装了 JDK。
8. **不要用 `gradle`/`maven` 拉依赖**：这个加载器只加载你的 jar 自己的类；如果模组还引用了第三方库，需要先打成 fat jar（或以后再加 classpath 支持）。

## 许可

MIT，见 [`LICENSE`](LICENSE)。