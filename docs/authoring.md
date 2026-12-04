# 当前插件作者规范

## 目录与职责

每个插件以稳定包 ID 为目录名：`plugins/<id>/`。ID 不按语言或插件类别分组；一个插件可以同时贡献多种能力。当前的实际宿主包合同以其固定版本[公开文档](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/packages.md)为准。

建议的单插件布局（按实际需要创建）：

```text
plugins/<id>/
├── README.md           # 说明、依赖、状态、安装与验证
├── src/                # 作者业务实现
├── package/            # 只包含清单模板与实际需要的运行资源
├── tests/              # 单元、合同、确定性集成测试
├── fixtures/           # 可选；非敏感测试输入
├── scripts/            # 可选；本插件构建或打包入口
└── validation/         # 可选；按版本、宿主与平台记录证据
```

语言所需的构建清单及锁文件放在插件自己的目录，或采用该语言常规布局并在 README 说明。公共脚本/共享库仅在出现真实重复需求后引入，不为规划插件创建空目录或虚构实现。

## 源码与发行物分离

- 源码根不是默认安装包根。参照 [当前 starter](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/README.md) 及 [其打包示例](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/examples/chat-tool-starter/pack.mjs)，将实际构建的目标平台可执行程序和必要资源复制到新的 staging 目录，再生成包根 `plugin.json`。
- 当前清单字段为 `format`、`id`、`version`、`entry`、`provides`、`requires`，新宿主还识别可选的 `host_requires`（最低宿主行为；与服务依赖分开）；服务与贡献声明按公开合同提供。Windows 入口为实际 .exe，Unix 入口需有可执行权限。
- 生成制品放在忽略的 `dist/` 下。以包 ID、版本、平台标识发行；需要多平台制品时分别构建。同 ID/版本在同一安装库中不得用不同内容覆盖。检查实际宿主安装摘要、平台及完整文件。
- 只打包已审核的运行文件；不打包 `src/`、测试、缓存、开发配置、密钥等非运行资源。禁止符号链接、特殊文件及路径逃逸。发行归档应提供可核对摘要，安装时由宿主重新校验。
- 不手工修改用户的受管安装快照、实例数据库或历史回执。运行数据由宿主管理或使用公开的插件私有状态合同。
- 发布目录/远程 catalog 只列实际已构建、已审核的制品；未完成合同的规划目录不生成 manifest、不伪装成可安装条目。只维护下述官方静态清单，不建市场或第三方索引。

## 产品体验、可靠性与证据

插件与原生功能遵守相同的用户质量原则。共同定义以宿主[交互质量原则](https://github.com/TheShy715/wecode/blob/main/docs/product/goals.md#交互质量原则原生与插件共同适用)、[可靠性与并发合同](https://github.com/TheShy715/wecode/blob/main/docs/standards/code.md#可靠性与并发合同)、[工程测试](https://github.com/TheShy715/wecode/blob/main/docs/standards/testing.md#怎么写)及[评测规范](https://github.com/TheShy715/wecode/blob/main/docs/standards/evaluation.md#评测资产与评分质量原则)为准。以下约束限定插件作者的责任；长期质量原则不替代固定兼容版本的公开插件协议，也不自动新增宿主能力要求。

| 原则 | 插件作者的实现与验收责任 |
| --- | --- |
| Perceived Latency（感知延迟） | 命令、管理 UI、连接及长任务提供真实及时的反馈和增量结果；不要阻塞宿主输入、伪造流式/进度或等待整个外部操作才显示真实状态。按真实入口测量首反馈、有效结果和端到端时间。 |
| Optimistic UI（乐观式更新） | 仅对适合回滚、低风险的本地交互使用待确认状态；实际启停、授权、安装、连接、发送、外部效果及任务终态由权威回执确认。处理拒绝、重连和乱序，不因 UI 更新重放副作用。 |
| Progressive Disclosure（渐进式披露） | 使用兼容宿主的通用 UI、独立详情和原生会话；默认显示用户目标、真实状态、必要下一步，按需查看原件与诊断。失败、未知效果及待用户操作不能被隐藏，不暴露无必要的内部 ID/报文或凭据。 |
| Information Scent（信息线索） | 插件名称、描述、工具参数、命令、管理动作及 Skill 清楚表达用途、边界和前置条件；遵循宿主一致的导航及术语，不做重复业务入口或常驻冗长提示。 |
| Graceful Degradation（优雅降级） | 单连接、账号、服务或可选呈现故障不影响无关实例与任务；保留原始数据、身份、真实限制及可恢复路径。不可静默扩大权限、切换未授权模型、丢历史或重试未知效果。 |
| Liveness（活性） | 声明外部依赖与进展假设；连接、队列、取消、重试、等待及恢复可观察且有明确责任。失败和不可确认结果如实结算，不永久挂起、无界重试或伪造完成。 |
| Deadlock Freedom（无死锁性） | 明确插件自身资源/锁/队列顺序、回调重入和释放路径；避免在排他资源内等待外部网络、宿主回调或用户输入。取消、停止、退役、异常和恢复要释放资源；超时与压力测试不是无死锁证明。 |
| Linearizability（线性一致性） | 对承诺原子的插件自身连接、配置及生命周期操作明确线性化点、冲突和读取语义；同一事实通过宿主公开合同对账，不复制宿主权威任务、权限、安装或配置账本。拒绝陈旧写入/回执，区分可延迟的缓存与实际已采用状态。 |
| Vacuously True（空真防护） | 独立证明测试实际执行、目标身份、观测范围、事件及分母完整，再断言成功/无重复/无泄漏等性质。无执行、空分母、漏采、跳过、错误身份不算通过；预期零副作用仍须有实际尝试和有效观测。保留合法空输入。 |

这些原则按实际风险和功能适用，不要求每个插件拥有 UI、模型、长期任务或独立锁；不把 Coyote Time、Hitstop、Impact Frame 等可选反馈手段变成默认要求。保持 Plugin First：公开合同已能表达的业务由插件负责；真正缺失通用能力时给出可复现反例，由主仓补最小公共机制，不要求按插件 ID 接线、不直接访问私有实现。

在现有测试和候选验收入口中落实正控、错误/缺证负控、真实故障/竞争窗口、外部效果和恢复证据；区分源码机制、固定对端、真实宿主与实际外部服务。主仓现行实施由 [W-261–269](https://github.com/TheShy715/wecode/blob/main/docs/implementation/work-queue.md#w-261) 统一跟踪，插件差额在本仓修复；不重复创建同义 W 任务或重开已经有效验证的 Magpie/企微切片，不增加无关平台、模型、公开发行或审批门槛。

## 最低验收

记录插件版本、宿主身份、操作系统/架构、安装摘要、真实操作及结果。覆盖正常运行、取消、错误、升级或退役、停用及历史读取；标出未执行项目。源码测试不等于宿主验收，宿主确定性测试也不等于真实外部服务或模型验收。

模型供应商类插件另需验证用户授权、模型目录同步、能力准确性、多轮工具、媒体、上下文整理、跨供应商切换、流式传输和在途任务绑定。不得为了插件接入降低 WeCode 已有 Agent 能力。

## 官方发行清单 v1

根目录 [catalog.json](../catalog.json) 只索引本仓库已经公开发行的安装包，每个包一条当前稳定发行记录。不是插件市场，也不代理下载、认证或模型调用。

- 顶层 `format: 1`、`plugins`。条目由包 `id`、显示 `name`、简短 `description`、`category`、`aliases`、当前 `version`、`requires`、`assets` 组成。`id` 和别名共享一个小写 ASCII 命名空间；显示名用来搜索和展示，不是稳定身份。公开目录的版本为三段十进制稳定版；这不改变宿主已支持的手工包版本。目录不是“任意不同版本均可升级”，不能借同步目录给用户降级。
- `requires` 是全部必需的宿主能力。例如 `model-provider.catalog.v1` 指[供应商目录合同 API 1](https://github.com/TheShy715/wecode/blob/ef83187e1b2170bb91b06d1511a6c14c8e0b50a1/docs/plugins/model-providers.md)。消费者用**实际支持的合同**判断，不解析 `dev-…` 为产品版本；不认识的能力不能当作已支持。Magpie 没有额外的宿主 SemVer 下限。若未来确有独立版本限制，须先定义相应兼容合同，不能添加消费者忽略的约束。
- 新发行包如果**必须**使用更高的宿主能力，在包根 `plugin.json.host_requires` 及目录条目的 `requires` 列出相同 ID；已有的本包目录服务隐含要求 `model-provider.catalog.v1`，无需更改历史 Magpie ZIP。只有旧目录能力或不依赖新能力的包必须省略 `host_requires`，不能写空数组或只重复旧目录 ID；否则旧清单解码器会拒绝整个包。例：要求命名独立推理用 `model-provider.named-inference.v1`；需要分帧、命名连接选项或结构化多字段交互时分别用 `model.complete.chunked-json.v1`、`model-provider.options.v1`、`ui.command-forms.v2`。单字段为 `ui.command-forms.v1`。若缺少表单时原 JSON 命令仍能完成全部业务，表单只是可选呈现，不必设为硬依赖。未知能力不会按已支持处理。新宿主的 `wecode plugin-kit` 输出当前二进制的 `host_contracts`；作者可用 `python3 scripts/check_catalog.py --host /absolute/path/to/installed/wecode --check-release` 同时核对实际宿主与已发行 ZIP。普通不指定宿主的检查不推断消费者支持范围。
- 每个 `assets` 条目用 `os` + `arch` 唯一标识目标（与 Rust 目标系统/架构名一致，如 `macos/aarch64`），包含确定版本的官方 ZIP `url`、正整数压缩字节数 `size` 和小写十六进制 `sha256`。没有匹配平台或必需合同，就没有可安装候选。当前没有 Intel Mac、Windows 或 Linux 的 Magpie 安装包。
- 目录固定来源是本仓 main 的 [原始 JSON](https://raw.githubusercontent.com/TheShy715/wecode-plugins/main/catalog.json)。初始下载地址只能是本仓 `releases/download/<id>-v<version>/<文件名>.zip` 的 HTTPS URL；不使用 latest、任意域名、凭据或查询参数。实际制品下载可跟随 GitHub 返回的 HTTPS `release-assets.githubusercontent.com` 临时地址，但该地址不能写入目录。发布者验证器限制目录到 1 MiB、ZIP 到 64 MiB。下载后先校验长度及完整摘要，再核对包身份；已登记版本不得换字节。核对摘要证明归档内容一致，不是对发布者的独立数字签名。
- 发布者先取得公开分发授权并发布真实制品。发布或更新后，运行下面两条命令核对合同、负控以及**公开下载到的字节**。检查只读，不安装、不解包到文件系统、不启动插件。之后更新清单；不根据代码版本推断已有制品。官方清单中移除条目也不卸载或停用用户已有包。

```sh
python3 -m unittest discover -s tests -v
python3 scripts/check_catalog.py --check-release
```

只需离线检查结构时省略 `--check-release`。查找合成第二作者、未知合同、命名冲突等确定性检查与真实网络校验分开，不用合成安装包冒充已发行条目。
