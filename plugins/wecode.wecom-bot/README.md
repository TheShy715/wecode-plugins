# 企业微信智能机器人（WeCode 独立插件）

让专门获准的企微成员把任务交给你指定的本机 WeCode 实例，并在原私聊或指定群聊中查看结果、查询状态或停止任务。机器人不运行另一套 Agent，也不需要公网回调服务器。

**0.1.0 是本地候选，不是公开发行版。** 没有在官方目录登记下载包；目前不能用 `wecode plugins install wecom-bot` 从网上安装。普通用户端的商业账号、群可见性及实际送达仍需使用专用测试 Bot 验收。本插件不读取现有企微客户端的登录态。

## 安装本地候选

1. 在 WeCode 源码根目录用 `cargo dev-install` 安装同时支持 `background.service.v1` 和 `a2a.tool-scope.v1` 的宿主。准备独立的本机测试实例和工作区，配置获准使用的模型；不要拿日常实例的插件选择、对话、记忆或账号做测试。
2. 在本插件源码目录构建当前平台的 Release 包：

   ```sh
   python3 scripts/pack.py --out /absolute/path/to/candidates
   ```

   命令打印的路径是受管安装用的 `package/`。旁边的 ZIP 和 `SHA256SUMS` 用于检查本地制品，不会上传。重复打包请给新的空候选目录；不要覆盖已核对的原件。
3. 将包导入**该测试实例实际使用的受管库**。`APP` 指向与当前 `wecode` 同一安装包内的 `wecode-app`，`STORE` 是该 profile 的 `plugins.package_store`，`PACKAGE` 是上一步输出的目录，`PROFILE` 是该测试实例的配置文件：

   ```sh
   "$APP" plugin-packages install "$STORE" "$PACKAGE"
   "$APP" plugin-packages verify "$STORE"
   wecode plugins enable wecode.wecom-bot@0.1.0 --profile "$PROFILE"
   wecode plugins setup wecode.wecom-bot --profile "$PROFILE"
   ```

   对于**没有受管库的新实例**，先按宿主的[公开作者上手指南](https://github.com/TheShy715/wecode/blob/main/docs/plugins/README.md)用 `plugin-packages init-managed` 建立新库，并将独立 profile 绑定该库、实例库和实例名。不要照抄示例的修订号 0 覆盖已有实例。平台要求受管私有目录可保护凭据；当前安全存储实现是 Unix 私有目录，不能把一个可构建的 Windows 包当成已可用于保存真实 Secret 的版本。

## 连接和使用

在企业微信创建**专用测试智能机器人**，选 **API 模式 / 长连接**。在刚才启动的**本机无回显向导**里输入 Bot ID、Secret、唯一允许的成员 userid。群 chatid 可留空；填写只允许同一获准成员在此群操作，不等于给全群本机权限。宿主工具默认为空，可选择已批准的有限工具名。若需要长任务完成后主动通知，只在向导中输入 `notify` 明确开启；默认关闭，仅允许回到原会话。不要把 Secret 发给 WeCode 聊天、填到面板表单、命令行参数或环境变量。

在该实例的 TUI `/commands` 或 Web 插件命令表单选「企微机器人」并启动，再查看状态。普通 WeCode 工具聊天也可以说「查看企微机器人的连接状态」或「启动已经配置好的企微机器人」；插件提供的 `wecom_bot_manage` 与面板共用查看、启动、停止操作，不接收账号或密钥。安装/启用、已安全配置、请求启动及实际在线是四件不同的事：`start_requested` 不代表订阅成功，只有 `phase=online` 才表示收到本代连接的订阅成功回执。准备关掉 TUI 后仍接收消息，应运行该测试实例的 `wecode serve --profile "$PROFILE"`（显式常驻）。使用面板的「停止」可停止该连接，停用插件可用 `wecode plugins disable wecode.wecom-bot --profile "$PROFILE"`。

获准用户在机器人私聊发送正常任务；若启用群聊，可在指定群按实际企微规则触发同一机器人。不要为验证而向真实工作群发送消息。

| 在原会话发送 | 实际行为 |
| --- | --- |
| 普通文本 | 交给本机 WeCode 的正常 A2A 任务入口；同一授权作用域的后续要求沿用当前上下文。 |
| `/status` | 查询该会话原任务，只根据宿主的状态和已产生的文本产物答复。 |
| `/stop` | 请求取消原任务，不撤销已经产生的工具/外部效果。 |
| `/new` | 在允许的任务边界开始新上下文，不接管别人的任务。 |
| `/file` | 把本会话已完成任务在宿主中实际返回的文本产物导出为 UTF-8 文本文件；没有对应结果不上传，不接受路径或任务 ID，不生成新的模型请求。 |

插件不伪造 Token 流：宿主只有受理状态或最终文本时，只报告这些可查事实。通道的回复以原请求 ID、原聊天和当前连接为准；模型输出中写了另一个群名或本机路径也不会改变收件人。已写入套接字、但上游 ACK 不明的发送不会自行重发。冷读状态不会重跑任务。

本机受管作者目录保存连接设置、任务绑定和送达状态。当前 Unix 实现使用私有目录和私有文件权限，**不是**钥匙串或额外加密。不要打包或分享该目录。停止/撤销连接后，在企微管理侧撤销或轮换已经不需要的 Bot Secret。

## 媒体边界

- 软件包含官方的图片/文件回调解析、限定 HTTPS 下载、解密、私有原件暂存和分片上传代码。只认经过身份校验的回调专用字段，不跟随正文、引用或重定向里的 URL；下载来源须本机预先明确允许，临时 AES key 不写入日志或模型输入。原件按原消息、账号、收件范围、连接代次绑定，使用随机临时文件名，不接受来信自带的任意路径。
- 本地处理上限 8 MiB/原件，至多四个图片项。只接收可实际解码且不超过 1200 万像素的 PNG/JPEG，以及 UTF-8 文本文件。不会解压或运行附件。上传使用每片最多 512 KiB 的原始字节，逐片核对 ACK；不把缺失 ACK 当成送达。
- **能解密不等于已经交给模型。** 当前受限 A2A 产品入口只准入文本。普通机器人收到图片、文件或混合消息时会在下载前拒绝，明确告知附件没有交给模型；当前没有面向用户的下载域名开关。上面的安全下载是独立模块，不等于已开放入站图像或任意文件。主动通知能力、商业服务的时间窗、配额与媒体成功送达，均不能仅凭本地合成对端证明。

## 协议来源及无凭据验证

参考企业微信的 [Node SDK 1.0.6（固定提交，MIT）](https://github.com/WecomTeam/aibot-node-sdk/tree/80615b987ef69c6028ad764924609247c0725955) 与 [Python SDK 1.0.1（固定提交，MIT）](https://github.com/WecomTeam/wecom-aibot-python-sdk/tree/6bcb59a9a636c566f4c6ea5268b228e3def1611a)。这是独立 Rust 实现，不捆绑这两个 SDK。

- 商用连接固定为 `wss://openws.work.weixin.qq.com`，不开放公网监听或自选代理。订阅、心跳和 ACK 匹配见官方 [ws.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/ws.ts)。被官方通知替换时不与新连接争抢；普通掉线才有界重连。
- 每条媒体回调的 URL、AES key 及五分钟 URL 时效见官方 [message.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/types/message.ts)。[crypto.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/crypto.ts) 指定 AES-256-CBC、IV 取解码 key 前 16 字节、按 32 字节验证 PKCS#7 填充；它不是带认证加密，下载来源与 TLS 校验不能省略。
- [client.ts](https://github.com/WecomTeam/aibot-node-sdk/blob/80615b987ef69c6028ad764924609247c0725955/src/client.ts) 对流式回复使用同一 stream ID；内容上限 20480 **字节**。上传依次使用 init、chunk、finish；以实际发送循环的零起始分片序号为准。MD5 是上游要求的素材字段，不替代宿主包或本地原件的 SHA-256。
- 在本目录运行 `cargo test --locked --features fixture`。测试使用合成身份、回环 WebSocket/HTTP、独立 OpenSSL 生成的非秘密向量；不连接商用服务。默认构建不提供合成服务器地址参数。安装宿主、受限工具和生命周期的证据见[专项验收目录](https://github.com/TheShy715/wecode/tree/main/experiments/plugins/plugin-first/wecom-bot)。
