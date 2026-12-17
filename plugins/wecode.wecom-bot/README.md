# 企业微信智能机器人（WeCode 独立插件）

让专门获准的企微成员把任务交给你指定的本机 WeCode 实例，并在原私聊或指定群聊中查看结果、查询状态或停止任务。机器人不运行另一套 Agent，也不需要公网回调服务器。

**0.1.12 是本地开发候选，不是公开发行版。** 没有在官方目录登记下载包；目前不能用 `wecode plugins install wecom-bot` 从网上安装。普通用户端的商业账号、群可见性及实际送达仍需使用专用测试 Bot 验收。本插件不读取现有企微客户端的登录态。

## 从 WeCode 连接并使用

插件已安装并启用后：

1. 在希望机器人使用的项目目录启动 `wecode`。隔离测试实例用 `wecode --profile "$PROFILE"`。打开 `/plugins`，选择企微机器人插件；如果先看到「管理连接」，进入即可。
2. 选「添加机器人」，用企微扫码或手填已有机器人的连接信息，按界面提示用自己的企微账号配对。已有本人配对的机器人可在这里选择「已配对机器人」绑定当前项目，不必重新扫码。
3. 选中机器人并按 Tab 进入详情，再选「启动」。等状态显示「在线」后，在企微私聊发普通消息。详情只有一条私聊时，打开会话会直接进入 WeCode 原会话。

在线机器人会让自动启动的 WeCode 后台保持运行。正常退出 TUI 后仍能收消息，不需要另开终端执行 `wecode serve`。要停某个机器人，在原面板打开它的详情并按「停止」；最后一个机器人停止且没有会话窗口和待处理任务时，自动启动的后台会退出。[正常退出与最后一项停止的实装验证](validation/native-panel-macos.json)。只有想显式常驻宿主时，才另外运行 `wecode serve --profile "$PROFILE"`。

## 排查普通文字回复耗时

机器人私有工作目录的 `events.sqlite` 中，`bot_delivery.timing` 随原投递回执保存。用同票的 `bot_inbox.task` 关联 WeCode 原任务。`received_unix_ms` 是收到企微回调的时间；`host_observed_ms` 和 `wire_started_ms` 是从收件起算、分别到读到宿主状态和发出企微回包的毫秒数；`wire_elapsed_ms` 是发出后等到企微确认、拒绝或超时的耗时；`polls` 是该票已发起的轮询次数。结合原有 `status` 读确认结果，不把超时算作送达。

记录只包含时间和次数，不记录正文，不在每次轮询时落盘。它不代表首字曾发到企微，也不代表用户已读。旧回执、控制消息及附件不回填。

## 安装本地候选

1. 在 WeCode 源码根目录用 `cargo dev-install` 安装满足 [`package/plugin.json`](package/plugin.json) 中 `host_requires` 的宿主。0.1.11 新增 `channel.operator-delivery.v1` 要求，不能安装于仍不支持该合同的旧宿主；无需因此替换仍在使用的 0.1.10。准备独立的本机测试实例和工作区，配置获准使用的模型；不要拿日常实例的插件选择、对话、记忆或账号做测试。
2. 在本插件源码目录构建当前平台的 Release 包：

   ```sh
   python3 scripts/pack.py --out /absolute/path/to/candidates
   ```

   命令打印的路径是受管安装用的 `package/`。旁边的 ZIP 和 `SHA256SUMS` 用于检查本地制品，不会上传。重复打包请给新的空候选目录；不要覆盖已核对的原件。
3. 将包导入**该测试实例实际使用的受管库**。`APP` 指向与当前 `wecode` 同一安装包内的 `wecode-app`，`STORE` 是该 profile 的 `plugins.package_store`，`PACKAGE` 是上一步输出的目录，`PROFILE` 是该测试实例的配置文件：

   ```sh
   "$APP" plugin-packages install "$STORE" "$PACKAGE"
   "$APP" plugin-packages verify "$STORE"
   wecode plugins enable wecode.wecom-bot@0.1.12 --profile "$PROFILE"
   ```

   对于**没有受管库的新实例**，先按宿主的[公开作者上手指南](https://github.com/TheShy715/wecode/blob/main/docs/plugins/README.md)用 `plugin-packages init-managed` 建立新库，并将独立 profile 绑定该库、实例库和实例名。不要照抄示例的修订号 0 覆盖已有实例。平台要求受管私有目录可保护凭据；当前安全存储实现是 Unix 私有目录，不能把一个可构建的 Windows 包当成已可用于保存真实 Secret 的版本。

## 配对与日常操作

从面板添加机器人时，默认用手机企业微信扫码创建或绑定机器人。不进入 TUI 时，也可用 `wecode plugins setup wecode.wecom-bot --profile "$PROFILE"` 打开本机设置。macOS 优先在系统「预览」中显示标准黑白二维码图片，打不开「预览」时回退到终端字符码，无需复制 Bot ID 和 Secret。已经创建 API 模式长连接机器人的用户可以选择手填。扫码返回的是机器人凭据，不是扫码人身份；两种普通入口都需要你在**自己的企微账号**私聊机器人，发送终端提供的一次性配对命令。只有该账号获得权限，不接受群消息，也不会把第一条普通消息的发送者绑定为本人。取消、超时或凭据验证失败不替换旧配置；若已在使用旧连接，先从插件管理停止再重配。不要把 Secret 或配对码发给其他人、WeCode 聊天、面板表单或命令参数。

本人配对成功后自动返回机器人列表。等待扫码或本人配对时按 Ctrl+C 取消，不会覆盖已保存的机器人。macOS 的预览窗口可独立关闭。Linux 桌面可打开终端所示的 PNG；SSH 登录时可另开本机终端，用 `scp HOST:二维码图片路径 .` 把 PNG 拉到自己的电脑再扫。保持原会话等待，扫码结束后远端临时图会删除，自己下载的副本请删除，不要分享图、链接或配对码。

未选择可用模型时不会接纳原消息；在 WeCode 连接并选择默认模型后，发一条新消息即可。若旧消息结果未知、失败或已停止，发不同的新消息可另起一段工作；旧回执会保留，不会重放原消息。若要接着做已确认停止的原任务，发送 `/resume 下一步要求`，原来的文件与已完成操作不重做。仍在停止、结果未知或原权限已变时不会继续；可用 `/status` 查看，必要时在本机打开原会话核对。曾允许外部工具且操作内容相同的重复请求会被拦住，以免执行两次。`/new` 只在你想主动另开会话时使用，不是恢复步骤。

普通本人私聊的文本默认进入 WeCode 普通工具会话，可用如常的模型和已获准工具，不用维护另一份工具列表。首次本机配对采用当时打开 WeCode 的工作区；已有配对可在该工作区从 `/plugins` 进入「已配对机器人」绑定，不用重新扫码。如果这个旧机器人正在运行，等它当前任务结束后，在同一面板停止并重新启动这个机器人即可采用绑定，不用退出 WeCode。换窗口、后台重启不会更换已绑定目录。保留状态、停止、文本结果导出及原私聊的长任务完成通知。超时完成通知不会跨重连补发。确实需要指定群或限制工具范围时，才选高级手填；它只允许单个明确指定的成员，选填群也不等于给全群授权。仅批准经过核实的 HTTPS 来源和必要的宿主工具。

在支持该入口的新宿主上，本机 Web 的「管理连接与会话 → 添加连接」会在这台电脑打开独立的私密设置页。扫码或手填之后，使用本人的企微私聊完成配对。页面提示添加成功即可关闭，原列表自动更新；从列表启停机器人。密钥不会进聊天、普通管理请求或 WeCode 的任务日志。不能打开本机桌面浏览器（包括无图形桌面的 SSH）时，请在原终端的 `/plugins` 里扫码或手填。不要把密钥发到远程聊天或普通 Web 表单。

除了 `/plugins`，也可在 TUI `/commands` 或 Web 插件命令表单查询连接状态。启停、改名和解绑请使用能选择当前连接的 `/plugins` 面板。普通 WeCode 工具聊天也可以说「查看企微机器人的连接状态」或「启动已经配置好的企微机器人」；插件提供的 `wecom_bot_manage` 与面板共用查看、启动、停止操作，不接收账号或密钥。安装/启用、已安全配置、请求启动及实际在线是四件不同的事：`start_requested` 不代表订阅成功，只有 `phase=online` 才表示收到本代连接的订阅成功回执。停用插件可用 `wecode plugins disable wecode.wecom-bot --profile "$PROFILE"`。

获准用户在机器人私聊发送正常任务；若启用群聊，可在指定群按实际企微规则触发同一机器人。不要为验证而向真实工作群发送消息。

| 在原会话发送 | 实际行为 |
| --- | --- |
| 普通文本 | 已绑定工作区的本人私聊走普通 WeCode 工具会话。可在企微和 WeCode 交替续问；WeCode 里的私有续问及其结果不会转发到企微。旧未绑定设置和已有显式限制不自动扩大权限。 |
| `/status` | 查看本会话最新任务的状态和已完成的回复，不显示内部编号。 |
| `/stop` | 请求取消原任务，不撤销已经产生的工具/外部效果。 |
| `/resume 下一步要求` | 仅本人私聊的普通会话：原任务安全结算后，按新要求接着做，不重跑旧操作。 |
| `/new` | 在允许的任务边界开始新上下文，不接管别人的任务。 |
| `/file` | 把本会话已完成任务在宿主中实际返回的文本产物导出为 UTF-8 文本文件；没有对应结果不上传，不接受路径或任务 ID，不生成新的模型请求。 |

如果当前任务的停止还没确认，可以在原私聊再发一次 `/stop`；查询状态本身不会发出停止。

本人私聊里，`/status` 可在已完成的答案旁显示这项任务首次普通文字回复的投递结果：企微已确认接收、明确拒绝接收，或尚未确认。企微确认接收不代表对方已读，也不是本次查询的投递结果。旧记录没有确证、只有超窗通知，或加上说明会挤掉原答案时，仍只显示原有任务状态与答案，不补发消息。见[普通本人私聊实装对照](validation/ordinary-owner-status-delivery-macos.json)。

宿主受理并开始处理后，企微会先在当前聊天中显示「WeCode 正在处理…」，取得结果后用同一条流式消息直接替换为答案；能够读到原任务实际阶段时，原消息还会更新为「正在等待模型回复」或「正在使用工具」，相同阶段不反复刷新。已直接得出结论或拒绝的请求不另发提示。这不是模型逐 Token 输出，不把思考、工具参数或本机的其他回复转给企微。若原连接仍在、任务两分钟内未结束，先结束该提示并可通过 `/status` 查看。已允许长任务通知时，文字任务完成后可以主动通知；本人私聊中，已授权的 UTF-8 和静态 PNG **文件**任务超时后也可以通知。原进度提示已确认结束、原连接仍在且文件来源仍获准时，才会把结果发回原私聊。直接发送的图片仍通过原会话查看结果。[实际阶段反馈](validation/working-stream-macos.json)与[文件超时验证和复跑命令](validation/ordinary-file-notification-macos.json)均使用隔离配置。通道的回复以原请求 ID、原聊天和当前连接为准；模型输出中写了另一个群名或本机路径也不会改变收件人。已写入套接字、但上游 ACK 不明的发送不会自行重发。冷读状态不会重跑任务。

本机受管作者目录保存连接设置、任务绑定和送达状态。当前 Unix 实现使用私有目录和私有文件权限，**不是**钥匙串或额外加密。不要打包或分享该目录。停止/撤销连接后，在企微管理侧撤销或轮换已经不需要的 Bot Secret。

### 多机器人

同一个宿主实例只安装一个插件。重复执行本机新增入口会添加独立机器人，不会替换前一次授权。同一个 Bot 不能并存两条连接。`/plugins` 直接选择连接，不用手填标识。独立管理调用先用 `wecom-bot.list` 查询：`bot_key` 仍用于 `status`，启停、改名、解绑改用所选行的 `connection_ref`。例如原先用 `{"bot_key":"…"}` 调用 `wecom-bot.stop`，现在传 `{"connection_ref":"…"}`。不再根据只有一个机器人自动推断写入目标；如果连接已更换，刷新列表、确认后再操作。列表保留显示名、实际连接状态、期望启动状态和已授权会话的原宿主引用，不返回账号或密钥。`rename` 仅改显示名；更换凭据前先停、再解绑，重新添加同一 Bot 会恢复该条目的本机身份和历史，默认仍为停止。解绑清掉本机凭据，不撤销企微管理侧的授权。

已有连接（包括旧作者重新写入后留下的连接）无需重新扫码。第一次再次管理时，在该行选「确认现有连接」，然后用当前行启停、改名或解绑。确认不会启动连接、更改授权、恢复旧标识或修改会话历史；原来已运行的连接保持运行。这个保护使用 macOS/Linux 支持扩展属性的本机文件系统，标记不含密钥；若受管插件库所在文件系统无法保存标记，需要先移到支持扩展属性的本机文件系统，现有连接仍可读取，或通过 WeCode 停用整个插件。

每个 Bot 独立保存工作状态、会话身份、事件去重及送达回执。首个启动请求启用宿主已提供的后台监管；最后一个停止请求释放保活。升级时旧单连接的设置原地改名、事件数据库不迁移，保留已授权本人、显示历史、原连接意图；为防止旧版误把多机器人共享保活当成原连接授权，旧二进制不再自动启动已迁移配置，回退仅用于核对包，不用旧向导覆盖现有数据。自 0.1.3 起，支持运行内管理清单的宿主可显示管理列表；不支持管理清单的旧宿主只能走本机设置、状态表单或上述显式管理调用，不能用旧表单盲选启停，不把该回退算作运行内体验。

[配对更换后的管理验证](validation/management-pairing-macos.json)记录了原会话、重新绑定、旧操作拒绝和私有权限恢复，使用真实已安装的 WeCode 与合成企微对端。

在原窗口再次确认同一工作区，不会清除已经允许的文件来源；从其他工作区打开设置也不会搬动已绑定的工作区。[两个机器人、两个窗口的实装对照](validation/workspace-confirmation-macos.json)

已配对的普通本人连接，可在支持可选工作区合同的 WeCode「连接详情」选择「更换新会话工作区」。确认后只采用当前 App 的项目供**新会话**使用；无需扫码、不会开新任务或重启机器人，原会话仍用其已保存工作区。也可在普通本地会话请 WeCode 对指定连接发起这个操作，然后按提示核对并确认。旧宿主和受限连接继续原设置流程。 [已安装双机器人 TUI、Web 和固定响应 AI First 对照](validation/ordinary-workspace-default-macos.json)。

支持所选私密动作的本机 WeCode 可以从已停止机器人的详情选择「重新绑定」。在现有私密页验证**同一个机器人和原授权本人**，再明确保存凭据。扫码返回另一机器人时不会替换旧连接；可手填原机器人的凭据。失败或取消不解绑，不影响其他机器人；保存只换凭据，不改工作区、已有授权和原会话。本机普通聊天可以发起这一明确操作并查询状态，仍由本人在私密页完成，不能在聊天里填写身份、配对码或密钥。在同时支持该动作的 Unix 宿主和作者版本上，SSH 或 Linux 无桌面的普通 TUI 可从同一详情进入私密终端：只输入该机器人的新 Secret（不回显），由原授权本人完成一次性校验后明确保存。旧宿主没有新终端入口，原私密网页与终端添绑保留。 [双 Bot 普通 Web、TUI 与 AI First 实装及回读](https://github.com/TheShy715/wecode/blob/main/experiments/plugins/plugin-first/wecom-bot/ordinary-selected-rebind-macos.json)使用封存的合成作者和回环固定对端，不是商业企微。复跑用本目录的 `tests/ordinary_selected_rebind.py`，参数 `--entry web|tui|ai`、普通已装 `--launcher`、由同一源码的 `cargo build --release --locked --features fixture` 生成的 `--fixture-bin`，以及 Playwright 所在的 WeCode `--browser-deps` 目录。每次使用新的合成配置；不要传真实账号或日常 profile。[前台 PTY 正常保存、修订过期与旧版兼容实装](https://github.com/TheShy715/wecode/blob/main/experiments/plugins/plugin-first/wecom-bot/ordinary-terminal-rebind-macos.json)复用同一脚本的 `--entry terminal-positive`、`terminal-stale` 或 `compat`，无须浏览器。PTY 仅模拟无桌面的呈现条件，未连接 SSH 服务器或真实企微。

双机器人独立 WebSocket 和固定模型复跑（使用隔离的已安装宿主，只有合成身份和回环对端）：

```sh
cargo build --locked --release --features fixture
python3 -B tests/installed.py --fixture-bin target/release/wecode-wecom-bot --launcher /path/to/installed/wecode --dual
```

如果本人私聊任务需要你做选择，支持提问的普通工具会话会在企微提示。打开 WeCode 的原会话，在标有「答复用于原渠道」的提问中选择或输入；这份答复可用于回复原企微聊天。仅在本机续问不会代答。也可在原企微聊天发 `/stop` 停止，不需要另建会话；高级受限模式不代答任何审批。

## 媒体边界

- 已绑定工作区的本人私聊可在支持图片的模型上发送一张原始静态 PNG，可带文字。首次接收图片前，在本机 `/plugins` 的企微设置中选「已配对机器人：管理图片来源」，只允许已核实的 HTTPS 来源。可随时清除，下张图生效，不改工作区和工具权限。图片与文字进入同一个普通会话，不改派到 A2A。高级受限模式则沿用已有 Agent Card 能力检查。下载通过正常 TLS，固定在已验证的公网地址，不读取任意正文 URL、引用、重定向或隐藏内网地址。图片上限 512 KiB、任一边 2048 像素、总像素 1,048,576；畸形、动画和 JPEG 不会交给模型。
- 已绑定的本人私聊也可以直接以「文件」发送 UTF-8 文本（64 KiB 内）或静态 PNG（512 KiB 内，像素上限与图片相同）。在本机 `/plugins → 企微机器人 → 添加机器人 → 已配对机器人：管理文件来源（文本、PNG）` 保存来源。升级前已允许的文本仍可直接使用；要让同一来源接收 PNG 文件，重新保存一次即可。退回只支持文本的旧版后，改过来源或解绑重绑，即使账号、工作区和域名都相同，升回来也要重新允许 PNG；不需要重新授权整个账号。图片消息的来源许可不会自动允许文件。保留原字节，不把文件写进项目，不根据扩展名猜类型。PDF、Office、其他二进制和群聊文件未开放。
- 已完成任务的公开文本产物可通过 `/file` 回到原聊天。不会读取消息或模型指定的本机文件路径；上传使用每片最多 512 KiB 的原始字节，逐片核对 ACK，丢失 ACK 不当成已送达，也不盲目重发。 普通本人私聊中，上传未成功或未得到可用引用时，只在原授权与原连接仍有效的情况下提示一次「文件未发送」。如果文件已经尝试发送但没有确认，会保留未确认状态，不补发。见[实际安装的发送对照](validation/ordinary-export-delivery-macos.json)。
- 原始 PNG 的 SHA-256 用于确认重投身份，宿主向模型提供实际图片；普通会话按 WeCode 的图片附件合同保存，高级受限路径不承诺冷读原文件。商业服务域名、配额、回复时间窗与送达仍需要真实测试账号验证，不能由本机合成对端代替。当前不会显示逐 Token 增量，入站文件仅支持上述 UTF-8 文本和静态 PNG。

本机普通输入依然不会发到企微。使用提供[原会话发送操作](https://github.com/TheShy715/wecode/blob/main/docs/guide/chat.md#明确发一条文字到原聊天)的 WeCode 时，可以在普通 TUI/Web 会话中单独编辑一条文字，经原已配对本人私聊发送。渠道确认不代表对方已读，回执未知不会自动重发。[实装双机器人运输证据](validation/ordinary-operator-delivery-macos.json)和[实装界面证据](https://github.com/TheShy715/wecode/blob/main/experiments/plugins/plugin-first/wecom-bot/native-operator-ui-macos.json)均使用本地合成对端，不代表商业企微已验收。

## 协议来源及无凭据验证

扫码创建和结果查询参考企业微信官方 CLI 的 [扫码实现（固定提交）](https://github.com/WecomTeam/wecom-cli/blob/078e7e10c2c815734892d60b915f155d39e6687b/crates/wecom-cli/src/auth/qrcode.rs)。普通手填不调用扫码服务。

参考企业微信的 [Node SDK 1.0.6（固定提交，MIT）](https://github.com/WecomTeam/aibot-node-sdk/tree/80615b987ef69c6028ad764924609247c0725955) 与 [Python SDK 1.0.1（固定提交，MIT）](https://github.com/WecomTeam/wecom-aibot-python-sdk/tree/6bcb59a9a636c566f4c6ea5268b228e3def1611a)。这是独立 Rust 实现，不捆绑这两个 SDK。

- 商用连接固定为 `wss://openws.work.weixin.qq.com`，不开放公网监听或自选代理。订阅、心跳和 ACK 匹配见官方 [ws.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/ws.ts)。被官方通知替换时不与新连接争抢；普通掉线才有界重连。
- 每条媒体回调的 URL、AES key 及五分钟 URL 时效见官方 [message.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/types/message.ts)。[crypto.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/crypto.ts) 指定 AES-256-CBC、IV 取解码 key 前 16 字节、按 32 字节验证 PKCS#7 填充；它不是带认证加密，下载来源与 TLS 校验不能省略。
- [client.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/client.ts) 对流式回复使用同一 stream ID；内容上限 20480 **字节**。上传依次使用 init、chunk、finish；以实际发送循环的零起始分片序号为准。MD5 是上游要求的素材字段，不替代宿主包或本地原件的 SHA-256。
- 在本目录运行 `cargo test --locked --features fixture`。测试使用合成身份、回环 WebSocket/HTTP、独立 OpenSSL 生成的非秘密向量；不连接商用服务。默认构建不提供合成服务器地址参数。安装宿主、受限工具和生命周期的证据见[专项验收目录](https://github.com/TheShy715/wecode/tree/main/experiments/plugins/plugin-first/wecom-bot)。

本人私聊的[实装双终端、工作区和原会话验收](validation/ordinary-owner-macos.json)覆盖实际宿主读取、等待反馈和原会话打开，也保留了修复前重开失败的对照。 [图片与文件实测](validation/ordinary-media-macos.json)核对了普通会话收到的 PNG 原字节、同一条消息的阶段变化、本机原会话及导出文件的内容；企微和模型对端均为本地固定对端。

[停止后在原会话继续](validation/ordinary-resume-macos.json)覆盖明确发送 `/resume`、本机先恢复、原文件保留以及结果未知时拒绝重派。两组均用实装宿主和独立插件，企微与模型仍为本地固定对端。
