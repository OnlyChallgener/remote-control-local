# iroh-relay 1.4.1 的改动

这里是 crates.io 上 iroh-relay 1.4.1 的原样拷贝（去掉了 `.cargo-ok` 和 `Cargo.lock`），
工作区根 `Cargo.toml` 用 `[patch.crates-io]` 让所有人（包括 iroh 客户端那一侧）都编译这一份。
服务端只加了 rc-relay 需要的钩子，不改原有行为：不用这些钩子时，和原版完全一样。
客户端只改了拨号时 IPv4/IPv6 的先后（见表最后一行）。

升级 iroh 时：拿新版本重新拷一份，按下表把改动补回去，再跑 `cargo test -p rc-relay`。

| 文件 | 改动 | 为什么 |
|---|---|---|
| `src/server.rs` | `AccessControl` 加方法 `allow_forward(src, dst, len) -> bool`，默认返回 `true`；`DynAccessControl` 和它的通用实现跟着加同名方法 | 原版只能在连接时决定放不放行，rc-relay 要按名单逐个数据包决定转不转发（名单变了马上生效，不用断开重连） |
| `src/server/client.rs` | `handle_frame_send_packet` 转发前先问 `allow_forward`，返回 `false` 就丢弃（计入 `send_packets_dropped`） | 同上，这是钩子的调用点 |
| `src/server.rs` | `RelayConfig` 加字段 `handlers: Vec<(Method, &'static str, HyperHandler)>`（`RelayConfig::new` 里为空）；`Server::spawn` 把它们注册到 HTTPS 服务上 | 加入中转（`/rc/claim`）和报名单（`/rc/guests`）等接口要和 `/relay` 用同一个端口、同一张证书 |
| `src/server/http_server.rs` | `HyperHandler` 类型从 `pub(super)` 改成 `pub` | 外部要能构造上面的 handler |
| `src/server/testing.rs` | 测试用的 `RelayConfig` 字面量补上 `handlers: Vec::new()` | 加了字段后原测试代码要能编译 |
| `src/client/tls.rs` | `dial_happy_eyeballs`：另一种地址（IPv4/IPv6）的第一个地址不再等 250 ms，和首选的同时拨，谁先连上用谁；加测试 `other_family_races_from_the_start` | 原版刚启动时还没测出 IPv6 能用，总是先拨 IPv4；家里电信 IPv4 到新加坡中转 210 ms 还大量丢包，IPv6 只要 50 ms，但 IPv4 先拨先连上，整条中转就卡在 IPv4 上（2026-11-24 实测） |
| `src/udp_relay.rs`、`src/server.rs`、`src/server/http_server.rs`、`src/server/clients.rs`、`src/server/testing.rs`、`src/client.rs`、`src/client/streams.rs`、`Cargo.toml` | 新增可选 UDP 数据通道（`RelayConfig::enable_udp_relay`，默认 `false`）：同端口复用 UDP 转发、`/relay` 101 响应头 `x-rc-udp: <port>,<token>` 派发会话令牌（认证授权通过后激活、断连立即回收）、支持 UDP↔UDP 零分配转发与 TCP↔UDP 跨协议互通、仍严格走 `allow_forward`；客户端解析 `x-rc-udp` 并通过 `Client::udp_relay()` 暴露（经 HTTP 代理时自动置 `None`） | 跨境 IPv4 链路存在 15%～20% 随机丢包时，原版 TCP/WebSocket 中转吞吐会塌缩至 2 Mbps 左右，同链路 UDP 实测可达 20+ Mbps 且无队头阻塞；保留 TCP 作为控制面与无缝回退，老客户端与不开 UDP 的中转 100% 兼容 |

其余客户端代码没有改。

2026-11-29 追加：

| 文件 | 改动 | 为什么 |
|---|---|---|
| `src/udp_relay.rs` | 服务端 `UDP_PEER_TTL` 10 秒改 3 秒，`TOUCH_REFRESH_INTERVAL` 2 秒改 500 ms | 客户端的 BYE 可能和 UDP 一起丢掉，服务端原来要 10 秒才停止往死掉的 UDP 推下行；现在 3 秒后就改走 TCP。客户端活跃时每 1 秒发 READY，路由不会过期。要求中转和客户端都用这一版（不再兼容旧客户端的 3 秒 READY） |
| `src/relay_map.rs` | `RelayConfig` 加 `keep` 字段（serde 默认 false、为 false 时不序列化）和 `keep_connected()`（2026-11-29） | 让 iroh 常连这台中转，见 `vendor/iroh/PATCHES.md` 同日条目；只是客户端配置，中转服务端不用重新部署 |
| `src/udp_relay.rs`、`src/server/clients.rs` | 加 `UdpRelayHub::deactivate_endpoint`；`Clients::register` 用新连接顶掉同一 `EndpointId` 的旧连接时，立即删掉旧连接的 UDP 下行路由（token 保留）（2026-12-01） | 客户端切网后重连 TCP，原来服务端最多 3 秒（`UDP_PEER_TTL`）还把下行往旧的 UDP 地址发，全部丢掉；现在马上改走新的 TCP 连接。测试 `udp_downlink_moves_to_a_replacing_connection_at_once` |
| `src/server/client.rs` | `write_frame` 由 `send` 改成 `feed`（只写缓冲）；发包分支顺手再取最多 15 个已排队的包；每轮末尾的 flush 加上写超时（2026-12-01） | 原来每个包都单独 flush 一次（一个 TLS 记录、一次 write 系统调用）。现在一轮最多 16 个包合成一次 flush，TCP 回退路径上中转的系统调用和 TLS 开销更少 |
| `Cargo.toml` | `[lib]` 的 `crate-type` 由 `["lib", "cdylib"]` 改为 `["lib"]`（2026-12-02） | `rc-android` 已将 `iroh-relay` 静态链接进 `librc_android.so`；保留 `cdylib` 会让 `cargo ndk` 多编译并拷贝一份无人加载的 `libiroh_relay.so`（约 1.04 MB）进 APK |
| `src/server/client.rs` | 被同 `EndpointId` 新连接顶替进入 `inactive` 状态（发出 `Status::SameEndpointIdConnected`）的旧连接在 2 秒后发出首轮保活 PING，并用 `new_ping_with_timeout(3s)` 配合 5 秒重复间隔探测（间隔严格大于超时，避免覆写超时计时器），重新恢复 `Status::Healthy` 时恢复默认间隔（2026-12-08） | 客户端切网重连后旧半开 TCP 留在 `inactive`，默认 25～30 秒才发 PING 判死；期间若新连接抖动断开，服务端会把死连接重新扶正为 `active` 吞掉包二十多秒。缩短非活跃探测周期既保留存活连接正常回退（不破坏上游 `test_clients_same_endpoint_id`），又可在约 5 秒内可靠清理半开死连接 |
| `src/server/clients.rs`、`src/server/client.rs`、`src/udp_relay.rs` | 登记时先锁定端点再启动 I/O；同一把锁下校验 active 并写入 UDP 路由，替换和注销串行清理；原连接仅在短探测 PONG 匹配且没有新 active 时恢复转发 | 防止先退出后入表、旧 READY 在清理后回写，以及新连接早退时将半开的旧连接提前扶正 |
