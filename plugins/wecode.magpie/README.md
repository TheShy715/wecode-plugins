# Magpie 模型供应商插件

把用户已经在 Magpie 打开的模型加入 WeCode 的模型目录。它是**目录插件，不是推理代理**：WeCode 直接调用用户批准的 Magpie 网关。插件不会接收会话、工具调用或图片，不参与生成，目录报文的大小上限不限制模型上下文。

版本 **0.1.1**，稳定包 ID `wecode.magpie`，服务 `model.provider.wecode.magpie`，API 1。使用支持[模型供应商目录 API 1](https://github.com/TheShy715/wecode/blob/279fde237ab07325d2dc5d665f50d504fc4675af/docs/plugins/model-providers.md)的 WeCode；旧宿主即便能安装该包，也不等于能将模型加入普通会话。已验证范围见[本机验收](validation/macos.md)。

## 普通用户安装

使用具有官方插件分发入口的 WeCode，在终端输入 `wecode plugins`，搜索 Magpie、选择安装并启用；也可直接运行 `wecode plugins install magpie`。本版只发布 Apple Silicon Mac 安装包。安装后打开 Magpie，按提示连接；账号可用模型同步后，即可在 WeCode 原有模型选择器里选择，无须逐个配置。安装不应改变已有默认模型。

旧版 WeCode 没有 `plugins` 命令；清单上线不等同于新版主程序已经发行。以下为手工安装和作者验收说明。

### 手工下载发行版

[Magpie 0.1.1](https://github.com/TheShy715/wecode-plugins/releases/tag/wecode.magpie-v0.1.1) 提供 macOS Apple Silicon（arm64）安装包与 `SHA256SUMS`，没有 Windows、Linux 或 Intel Mac 安装包。将两个文件下载到同一目录，运行 `shasum -a 256 -c SHA256SUMS`。校验通过后解压，将含 `plugin.json` 的目录作为下文的 `PACKAGE_ROOT` 进行受管安装。

## 连接和授权

1. 在 Magpie 中添加或登录要使用的上游。在 WeCode 中启用插件。已有获准网关连接时，在 Web 插件页选择「关联已有模型连接」，无需重新输入凭据。首次添加时，在终端使用 `wecode setup --provider-plugin wecode.magpie`，按本机提示批准实际网关连接；尚未配置插件存储时追加 `--plugin-selection INSTANCES_DB PACKAGE_STORE`。不需要逐个输入模型 ID。不要把另一个模型平台的上游登录凭据给 WeCode。插件不会扫描账号、钥匙串或配置文件。
2. 本机回环：WeCode 批准具体服务地址和协议后，插件按 Magpie 的[公开第三方应用合同](https://usemagpie.ai/docs/integrate)确认服务身份，读取该服务的当前模型目录。以公开客户端标识访问，不读取密钥，不跟随跳转，不使用系统代理或自动尝试其他端口。Magpie 未启动或不是预期服务时，不发布虚假候选。
3. 远程：由宿主使用**该连接自己的网关键**获取完整、受限的目录；密钥不传给插件。宿主未取得完整列表时不推断为空，也不自行尝试匿名读取。授权需在宿主本机的受保护凭据入口完成，账号鉴权仍由 Magpie 管理。有关远程 key 的取得、限制及撤销，见[官方远程连接指南](https://usemagpie.ai/docs/remote)。
4. 同步成功后，在 WeCode 原有模型选择器中使用供应商返回的原始 ID。更改默认、摘要或备用模型要走宿主原有操作；安装插件本身不改这些设置。已有受限目录时，本机无密钥的额外元数据调用只能在其范围内补充能力，不能扩大模型集合。

目录提供的窗口、最大输出、输入模态和工具支持按每个模型读取；不从模型名猜测。Magpie 支持流式协议，但此版本的真实目录不提供逐模型流式标记，所以该字段是“未知”，不是“禁止”。只得到远程 ID 时，插件不编造任何元数据；现有 API 只允许在 OpenAI Chat 返回这样的非空远程目录。其他协议若没有其必需的逐模型输出额度，明确不可用。带供应商前缀的 ID 不能当成 Gemini 原生 URL 的单段模型名。该边界不改变任何已派发请求或原有手工配置。

## 从源码构建候选

需本机 Rust/Cargo（支持 edition 2024）和 Python 3，运行包本身只需目标平台的可执行文件。依赖锁在 Cargo.lock。以下命令在本插件目录执行：

```sh
python3 scripts/pack.py
```

Windows 用 `py -3 scripts/pack.py`。输出行是可直接安装的 **package/** 目录；同级是带目标三元组的 ZIP 和该 ZIP 的 SHA256SUMS。包内只有 manifest、原生入口和当前目标依赖的上游许可证及声明。可用 `--out 全新目录` 另行暂存；命令不覆盖同名候选、不安装或发布。已有统一的 Cargo 构建缓存可照常复用。

## 受管安装、升级和移除

在支持供应商合同的 WeCode 中，从受信任的候选包目录安装和启用，不要移动文件到安装库或直接改实例库。也可以使用[现有包管理器](https://github.com/TheShy715/wecode/blob/279fde237ab07325d2dc5d665f50d504fc4675af/docs/plugins/packages.md)。以下是维护者等效命令，`wecode-app` 指当前开发安装内的程序：

```text
wecode-app plugin-packages install STORE PACKAGE_ROOT
wecode-app plugin-packages verify STORE
wecode-app plugin-instances enable INSTANCES_DB INSTANCE REV wecode.magpie 0.1.1 --store STORE
```

`STORE` 和 `INSTANCES_DB` 使用当前宿主的受管存储；如果是新建的独立验收环境，先 `plugin-packages init-managed STORE`，然后按宿主文档通过 `plugin-instances save ... --store STORE` 设置初始实例。不要重新初始化在用目录。用 `plugin-instances show INSTANCES_DB INSTANCE` 取当前修订号 REV。

- 升级：安装并 verify **不同版本**的完整候选，再用最新 REV 启用新版本。对同版本不同字节，安装器会拒绝替换。
- 回退：旧版本仍安装且未退役时，直接用最新 REV 启用旧版本。切换选择不重写旧任务回执。
- 停用和重新启用：`plugin-instances disable INSTANCES_DB INSTANCE REV wecode.magpie --store STORE`；恢复时重新启用所需版本。
- 卸载：停用且处理好宿主显示的引用后，`plugin-packages retire STORE wecode.magpie VERSION`，然后 `plugin-packages uninstall STORE wecode.magpie VERSION`。不要删目录代替卸载。

## 验证

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
python3 tests/test_package.py --package PACKAGE_ROOT -v
python3 tests/test_managed.py --wecode-app /path/to/wecode-app --package PACKAGE_ROOT
```

最后一条只在临时受管库做真实安装与生命周期验证；可加 `--previous PREVIOUS_PACKAGE_ROOT` 测已安装旧版本 → 新版本 → 回退 → 重新启用。普通用户界面与真实模型任务是独立的宿主端验收，不由合成 HTTP、直接运行插件或 package verify 代替。真实多轮工具、图片和冷接续的证据记在 [WeCode 集成验收](https://github.com/TheShy715/wecode/blob/93631264ba5197a8060ebe4b80f8a6b9e4b7df10/docs/implementation/model-provider-plugins.md#integrated-evidence)。
