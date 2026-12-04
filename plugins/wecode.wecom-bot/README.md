# 企业微信智能机器人（WeCode 独立插件）

让专门获准的企微成员把任务交给你指定的本机 WeCode 实例，并在原私聊或指定群聊中查看结果、查询状态或停止任务。机器人不运行另一套 Agent，也不需要公网回调服务器。

**0.1.9 是本地候选，不是公开发行版。** 没有在官方目录登记下载包；目前不能用 `wecode plugins install wecom-bot` 从网上安装。普通用户端的商业账号、群可见性及实际送达仍需使用专用测试 Bot 验收。本插件不读取现有企微客户端的登录态。

## 安装本地候选

1. 在 WeCode 源码根目录用 `cargo dev-install` 安装同时支持 `background.service.v1`、`a2a.tool-scope.v1`、`channel.workspace.v1` 和 `channel.tool-conversation.v1` 的宿主。准备独立的本机测试实例和工作区，配置获准使用的模型；不要拿日常实例的插件选择、对话、记忆或账号做测试。
2. 在本插件源码目录构建当前平台的 Release 包：

   ```sh
   python3 scripts/pack.py --out /absolute/path/to/candidates
   ```

   命令打印的路径是受管安装用的 `package/`。旁边的 ZIP 和 `SHA256SUMS` 用于检查本地制品，不会上传。重复打包请给新的空候选目录；不要覆盖已核对的原件。
3. 将包导入**该测试实例实际使用的受管库**。`APP` 指向与当前 `wecode` 同一安装包内的 `wecode-app`，`STORE` 是该 profile 的 `plugins.package_store`，`PACKAGE` 是上一步输出的目录，`PROFILE` 是该测试实例的配置文件：

   ```sh
   "$APP" plugin-packages install "$STORE" "$PACKAGE"
   "$APP" plugin-packages verify "$STORE"
   wecode plugins enable wecode.wecom-bot@0.1.9 --profile "$PROFILE"
   wecode plugins setup wecode.wecom-bot --profile "$PROFILE"
   ```

   对于**没有受管库的新实例**，先按宿主的[公开作者上手指南](https://github.com/TheShy715/wecode/blob/main/docs/plugins/README.md)用 `plugin-packages init-managed` 建立新库，并将独立 profile 绑定该库、实例库和实例名。不要照抄示例的修订号 0 覆盖已有实例。平台要求受管私有目录可保护凭据；当前安全存储实现是 Unix 私有目录，不能把一个可构建的 Windows 包当成已可用于保存真实 Secret 的版本。

## 连接和使用

运行 `wecode plugins setup wecode.wecom-bot`，默认用手机企业微信扫码创建或绑定机器人。macOS 优先在系统「预览」中显示标准黑白二维码图片，打不开「预览」时回退到终端字符码，无需复制 Bot ID 和 Secret。已经创建 API 模式长连接机器人的用户可以选择手填。扫码返回的是机器人凭据，不是扫码人身份；两种普通入口都需要你在**自己的企微账号**私聊机器人，发送终端提供的一次性配对命令。只有该账号获得权限，不接受群消息，也不会把第一条普通消息的发送者绑定为本人。取消、超时或凭据验证失败不替换旧配置；若已在使用旧连接，先从插件管理停止再重配。不要把 Secret 或配对码发给其他人、WeCode 聊天、面板表单或命令参数。

本人配对成功后自动返回机器人列表。等待扫码或本人配对时按 Ctrl+C 取消，不会覆盖已保存的机器人。macOS 的预览窗口可独立关闭。Linux 桌面可打开终端所示的 PNG；SSH 登录时可另开本机终端，用 `scp HOST:二维码图片路径 .` 把 PNG 拉到自己的电脑再扫。保持原会话等待，扫码结束后远端临时图会删除，自己下载的副本请删除，不要分享图、链接或配对码。

未选择可用模型时不会接纳原消息；在 WeCode 连接并选择默认模型后，发一条新消息即可。若旧消息结果未知、失败或已停止，发一条新消息即可继续；宿主保留旧回执，不重放原消息。曾允许外部工具且操作内容相同的重复请求会被拦住，以免执行两次。`/new` 只在你想主动另开会话时使用，不是恢复步骤。

普通本人私聊的文本默认进入 WeCode 普通工具会话，可用如常的模型和已获准工具，不用维护另一份工具列表。首次本机配对采用当时打开 WeCode 的工作区；已有配对可在该工作区从 `/plugins` 进入「已配对机器人」绑定，不用重新扫码。如果这个旧机器人正在运行，等它当前任务结束后，在同一面板停止并重新启动这个机器人即可采用绑定，不用退出 WeCode。换窗口、后台重启不会更换已绑定目录。保留状态、停止、文本结果导出及原私聊的长任务完成通知。通知仅限当前连接内的文字任务，不跨重连补发。确实需要指定群、额外工具或图片来源时，才选高级手填；它只允许单个明确指定的成员，选填群也不等于给全群授权。仅批准经过核实的 HTTPS 来源和必要的宿主工具。

在该实例的 TUI `/commands` 或 Web 插件命令表单选「企微机器人」并启动，再查看状态。普通 WeCode 工具聊天也可以说「查看企微机器人的连接状态」或「启动已经配置好的企微机器人」；插件提供的 `wecom_bot_manage` 与面板共用查看、启动、停止操作，不接收账号或密钥。安装/启用、已安全配置、请求启动及实际在线是四件不同的事：`start_requested` 不代表订阅成功，只有 `phase=online` 才表示收到本代连接的订阅成功回执。准备关掉 TUI 后仍接收消息，应运行该测试实例的 `wecode serve --profile "$PROFILE"`（显式常驻）。使用面板的「停止」可停止该连接，停用插件可用 `wecode plugins disable wecode.wecom-bot --profile "$PROFILE"`。

获准用户在机器人私聊发送正常任务；若启用群聊，可在指定群按实际企微规则触发同一机器人。不要为验证而向真实工作群发送消息。

| 在原会话发送 | 实际行为 |
| --- | --- |
| 普通文本 | 已绑定工作区的本人私聊走普通 WeCode 工具会话；后续直接沿用当前会话。旧未绑定设置和已有显式限制不自动扩大权限。 |
| `/status` | 查询该会话原任务，只根据宿主的状态和已产生的文本产物答复。 |
| `/stop` | 请求取消原任务，不撤销已经产生的工具/外部效果。 |
| `/new` | 在允许的任务边界开始新上下文，不接管别人的任务。 |
| `/file` | 把本会话已完成任务在宿主中实际返回的文本产物导出为 UTF-8 文本文件；没有对应结果不上传，不接受路径或任务 ID，不生成新的模型请求。 |

宿主受理并开始处理后，企微会先在当前聊天中显示「WeCode 正在处理…」，取得结果后用同一条流式消息直接替换为答案；已直接得出结论或拒绝的请求不另发提示。这是任务状态，不是模型逐 Token 输出。若原连接仍在、任务两分钟内未结束，先结束该提示并可通过 `/status` 查看；原有主动通知只在已授权时使用。[M1 Pro 实际宿主验收及复跑命令](validation/working-stream-macos.json)。通道的回复以原请求 ID、原聊天和当前连接为准；模型输出中写了另一个群名或本机路径也不会改变收件人。已写入套接字、但上游 ACK 不明的发送不会自行重发。冷读状态不会重跑任务。

本机受管作者目录保存连接设置、任务绑定和送达状态。当前 Unix 实现使用私有目录和私有文件权限，**不是**钥匙串或额外加密。不要打包或分享该目录。停止/撤销连接后，在企微管理侧撤销或轮换已经不需要的 Bot Secret。

### 多机器人

同一个宿主实例只安装一个插件。重复执行本机新增入口会添加独立机器人，不会替换前一次授权。同一个 Bot 不能并存两条连接。面板或管理命令以不透明的 `bot_key` 选中机器人；`list` 返回显示名、实际连接状态、期望启动状态和已授权会话的原宿主引用，不返回账号和密钥。有多个机器人时，查询、启动和停止必须明确指出目标。`rename` 仅改显示名；更换凭据前先停、再解绑，重新添加同一 Bot 会恢复该条目的本机身份和历史，默认仍为停止。解绑清掉本机凭据，不撤销企微管理侧的授权。

每个 Bot 独立保存工作状态、会话身份、事件去重及送达回执。首个启动请求启用宿主已提供的后台监管；最后一个停止请求释放保活。升级时旧单连接的设置原地改名、事件数据库不迁移，保留已授权本人、显示历史、原连接意图；为防止旧版误把多机器人共享保活当成原连接授权，旧二进制不再自动启动已迁移配置，回退仅用于核对包，不用旧向导覆盖现有数据。自 0.1.3 起，支持运行内管理清单的宿主可显示管理列表；旧宿主走本机设置与已有命令表单，不把该回退算作运行内体验。

双机器人独立 WebSocket 和固定模型复跑（使用隔离的已安装宿主，只有合成身份和回环对端）：

```sh
cargo build --locked --release --features fixture
python3 -B tests/installed.py --fixture-bin target/release/wecode-wecom-bot --launcher /path/to/installed/wecode --dual
```

## 媒体边界

- 普通文本会话暂不接纳图片，也不把同一会话的图片改派到 A2A。原高级受限模式仅在宿主 Agent Card 实际支持受限图片输入、收件人获准并且下载来源已在本机允许时，支持一张原始静态 PNG；普通混合消息可附真实字幕。下载通过正常 TLS，固定在已验证的公网地址，不读取任意正文 URL、引用、重定向或隐藏内网地址。图片上限 512 KiB、任一边 2048 像素、总像素 1,048,576；畸形、动画、JPEG、任意上传文件都不会交给模型。
- 已完成任务的公开文本产物可通过 `/file` 回到原聊天。不会读取消息或模型指定的本机文件路径；上传使用每片最多 512 KiB 的原始字节，逐片核对 ACK，丢失 ACK 不当成已送达，也不盲目重发。
- 原始 PNG 的 SHA-256 用于确认重投身份，宿主向模型提供实际图片，且只保留模型用图和原件摘要，不声称 A2A 冷读接口能取回原始文件。商业服务域名、配额、回复时间窗与送达仍需要真实测试账号验证，不能由本机合成对端代替。当前不会显示逐 Token 增量，也不支持将普通上传文件注入宿主。

## 协议来源及无凭据验证

扫码创建和结果查询参考企业微信官方 CLI 的 [扫码实现（固定提交）](https://github.com/WecomTeam/wecom-cli/blob/078e7e10c2c815734892d60b915f155d39e6687b/crates/wecom-cli/src/auth/qrcode.rs)。普通手填不调用扫码服务。

参考企业微信的 [Node SDK 1.0.6（固定提交，MIT）](https://github.com/WecomTeam/aibot-node-sdk/tree/80615b987ef69c6028ad764924609247c0725955) 与 [Python SDK 1.0.1（固定提交，MIT）](https://github.com/WecomTeam/wecom-aibot-python-sdk/tree/6bcb59a9a636c566f4c6ea5268b228e3def1611a)。这是独立 Rust 实现，不捆绑这两个 SDK。

- 商用连接固定为 `wss://openws.work.weixin.qq.com`，不开放公网监听或自选代理。订阅、心跳和 ACK 匹配见官方 [ws.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/ws.ts)。被官方通知替换时不与新连接争抢；普通掉线才有界重连。
- 每条媒体回调的 URL、AES key 及五分钟 URL 时效见官方 [message.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/types/message.ts)。[crypto.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/crypto.ts) 指定 AES-256-CBC、IV 取解码 key 前 16 字节、按 32 字节验证 PKCS#7 填充；它不是带认证加密，下载来源与 TLS 校验不能省略。
- [client.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/client.ts) 对流式回复使用同一 stream ID；内容上限 20480 **字节**。上传依次使用 init、chunk、finish；以实际发送循环的零起始分片序号为准。MD5 是上游要求的素材字段，不替代宿主包或本地原件的 SHA-256。
- 在本目录运行 `cargo test --locked --features fixture`。测试使用合成身份、回环 WebSocket/HTTP、独立 OpenSSL 生成的非秘密向量；不连接商用服务。默认构建不提供合成服务器地址参数。安装宿主、受限工具和生命周期的证据见[专项验收目录](https://github.com/TheShy715/wecode/tree/main/experiments/plugins/plugin-first/wecom-bot)。

本人私聊的[实装双终端、工作区和原会话验收](validation/ordinary-owner-macos.json)覆盖实际宿主读取、等待反馈和原会话打开，也保留了修复前重开失败的对照。
