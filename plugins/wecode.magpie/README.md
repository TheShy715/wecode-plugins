# Magpie 模型供应商插件

在 Apple Silicon Mac 上，将你已在 Magpie 中启用的模型加入 WeCode 的模型选择器。安装的是目录插件：日常的会话、工具和图片由 WeCode 直接发给选中的模型，不经过插件。

## 安装和使用

1. 打开 Magpie，确保里面至少有一个你已获准使用的模型。
2. 在支持官方插件分发命令的 WeCode 开发版运行 `wecode plugins`，搜索 **Magpie**，选择安装并启用。也可以直接运行：
   ```sh
   wecode plugins install magpie
   ```
3. 复用已有获准的 Magpie 网关连接；若第一次使用，在 `/plugins` 选择 Magpie 的「连接」，即可发现本机服务并同步模型。不用手填模型 ID，也不要把上游账号的密码或密钥发到聊天里。
4. 在 WeCode 原有的 TUI `/model` 或 Web 模型选择器里选择 Magpie 返回的模型即可聊天。启用不会自动把它设为默认模型，也不会移除其他供应商。

[公开安装包 0.1.2](https://github.com/TheShy715/wecode-plugins/releases/tag/wecode.magpie-v0.1.2) 只提供 macOS arm64，不提供 Intel Mac、Windows 或 Linux 二进制。宿主须支持[模型供应商目录 API 1](https://github.com/TheShy715/wecode/blob/ef83187e1b2170bb91b06d1511a6c14c8e0b50a1/docs/plugins/model-providers.md)；插件发布不等于旧版 WeCode 有了 `plugins` 命令。需要手工安装或从源码构建时，见[维护者说明](MAINTAINING.md)。本机服务发现需支持该能力的宿主和 0.1.2 或更新的插件。已装 0.1.1 时可从 `/plugins` 更新，或运行 `wecode plugins update magpie`。

## 连接与可用能力

- 本机回环：WeCode 批准具体服务地址和协议后，插件按 Magpie 的[公开第三方应用合同](https://usemagpie.ai/docs/integrate)确认服务身份，读取该服务的当前模型目录。以公开客户端标识访问，不读取密钥，不跟随跳转，不使用系统代理或自动尝试其他端口。Magpie 未启动或不是预期服务时，不发布虚假候选。
- 远程：由宿主使用**该连接自己的网关键**获取完整、受限的目录；密钥不传给插件。宿主未取得完整列表时不推断为空，也不自行尝试匿名读取。授权需在宿主本机的受保护凭据入口完成，账号鉴权仍由 Magpie 管理。有关远程 key 的取得、限制及撤销，见[官方远程连接指南](https://usemagpie.ai/docs/remote)。
- 同步成功后，在 WeCode 原有模型选择器中使用供应商返回的原始 ID。更改默认、摘要或备用模型要走宿主原有操作；安装插件本身不改这些设置。已有受限目录时，本机无密钥的额外元数据调用只能在其范围内补充能力，不能扩大模型集合。

目录提供的窗口、最大输出、输入模态和工具支持按每个模型读取；不从模型名猜测。Magpie 支持流式协议，但此版本的真实目录不提供逐模型流式标记，所以该字段是“未知”，不是“禁止”。只得到远程 ID 时，插件不编造任何元数据；现有 API 只允许在 OpenAI Chat 返回这样的非空远程目录。其他协议若没有其必需的逐模型输出额度，明确不可用。带供应商前缀的 ID 不能当成 Gemini 原生 URL 的单段模型名。该边界不改变任何已派发请求或原有手工配置。


包 ID `wecode.magpie`；服务 `model.provider.wecode.magpie`，API 1。[本机包验证](validation/macos.md) · [WeCode 真实模型验收](https://github.com/TheShy715/wecode/blob/ef83187e1b2170bb91b06d1511a6c14c8e0b50a1/docs/implementation/archive/model-provider-plugins.md#w-212)。
