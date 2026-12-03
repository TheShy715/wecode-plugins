# WeCode Plugins

WeCode 的独立插件源码与发行协作仓库。主程序与通用扩展合同在 [WeCode](https://github.com/TheShy715/wecode)；主程序的发行资产在 [wecode-release](https://github.com/TheShy715/wecode-release)。本仓库不复制宿主源码，也不代替宿主的受管安装库。

## 当前插件

| 插件 | 类型 | 状态 |
| --- | --- | --- |
| [Magpie](plugins/wecode.magpie/README.md) | 模型供应商 | 规划中，尚无可安装包；等待通用供应商合同与实际接口核实 |

当前没有按新宿主合同发布的插件制品。不要把规划目录当作安装地址，也不把本仓库当成已经接入 WeCode 的远程插件市场。

## 仓库结构

```text
wecode-plugins/
├── plugins/                  # 当前宿主合同的插件，一插件一目录
│   └── wecode.magpie/        # 首个模型供应商插件（规划）
├── docs/
│   └── authoring.md          # 目录、构建、发行与验收约定
├── legacy/                   # 冻结旧协议资产（含旧工具与验收）
├── .github/workflows/         # 仓库检查
├── CONTRIBUTING.md
└── README.md
```

插件源码、打包输入、构建产物和宿主安装快照分别管理。实际新增插件时按[作者规范](docs/authoring.md)建立所需目录；不创建无内容的框架，不提交二进制、真实凭据或用户数据。

## 安装与开发

开发者先阅读对应宿主版本的[公开插件文档](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/README.md)、[包与实例](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/packages.md)、[进程服务合同](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/services.md)及[模型策略](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/strategies.md)。使用兼容的宿主和目标平台构建实际包根，再走宿主已有的安装、启用及验证路径。安装不负责编译源码。

本仓库尚不提供新的统一远程安装命令或可下载的 Magpie 包。发布前必须实际验证兼容性，不能仅凭目录存在宣称可用。

## 历史插件

[legacy/](legacy/) 完整保留历史市场的三个插件（JSON 检查、Markdown 链接检查、文本统计）、原 catalog、构建脚本、测试和验收材料。旧 manifest 不是当前宿主接受的格式，旧验收只对原版本与原宿主有效。原路径和字节也可从[迁移前提交](https://github.com/TheShy715/wecode-plugins/tree/88b6b1375014607586c2bff7fe853e008f90a235)读取。

旧资产若重新使用，须依据当前公开合同移植、提高版本、重新打包和真实宿主验收；不将旧目录直接作为当前安装源。

## 贡献

见 [CONTRIBUTING.md](CONTRIBUTING.md)。仓库为公开可见；内部服务细节、凭据、私人材料以及未获许可的代码不得提交。公开可见不等于已经授予开源再分发许可。
