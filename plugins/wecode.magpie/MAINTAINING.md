# Magpie 插件构建、手工安装和验收

本文面向插件作者、维护者和需要手工包入口的用户。[日常安装和使用](README.md)无需操作安装库。

## 手工下载发行版

[Magpie 0.1.1](https://github.com/TheShy715/wecode-plugins/releases/tag/wecode.magpie-v0.1.1) 提供 macOS Apple Silicon（arm64）安装包与 `SHA256SUMS`，没有 Windows、Linux 或 Intel Mac 安装包。将两个文件下载到同一目录，运行 `shasum -a 256 -c SHA256SUMS`。校验通过后解压，将含 `plugin.json` 的目录作为下文的 `PACKAGE_ROOT` 进行受管安装。

## 从源码构建候选

需本机 Rust/Cargo（支持 edition 2024）和 Python 3，运行包本身只需目标平台的可执行文件。依赖锁在 Cargo.lock。以下命令在本插件目录执行：

```sh
python3 scripts/pack.py
```

Windows 用 `py -3 scripts/pack.py`。输出行是可直接安装的 **package/** 目录；同级是带目标三元组的 ZIP 和该 ZIP 的 SHA256SUMS。包内只有 manifest、原生入口、明确列入的本机发现声明和当前目标依赖的上游许可证与声明。可用 `--out 全新目录` 另行暂存；命令不覆盖同名候选、不安装或发布。已有统一的 Cargo 构建缓存可照常复用。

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

## 本机发现（0.1.2 本地候选）

0.1.2 在包内增加 `provider-discovery.json`。这是给支持本机发现的宿主读的静态声明，不是模型目录，也不改变 `model.provider.wecode.magpie` API 1。已发布 0.1.1 没有这个资源，仍可手工或从已有获准连接接入。正式发布前不将本地候选登记到官方清单。

本声明仅提供 [Magpie 官方文档](https://usemagpie.ai/docs/integrate)中的单个默认回环目标：`http://127.0.0.1:3425/v1`、OpenAI Chat、不需要网关键。确认连接前，宿主按声明对同源 `/api/hello` 发有界、无凭据的 GET，仅在响应身份 `name` 为 `magpie` 时将其作为候选。发现只确认自报的本机服务身份，不证明实际账户、模型目录或授权；用户明确选择后方可连接并走既有目录同步。服务没运行、身份不符或探测失败时，不扫描其他端口、不跟随重定向，不启动插件尝试更多地址。自定义端口及远程服务通过已有连接入口配置；不读取 Magpie 私有配置、钥匙串或上游凭据。

`tests/test_package.py` 校验实际包和 ZIP 含声明、精确内容以及原 API 1 黑盒回归。宿主应另测正向探测、错误身份、重定向、中断、迟到候选与连接授权，不用包内容检查冒充完整连接验收。
