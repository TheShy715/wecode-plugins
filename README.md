# WeCode Plugins

WeCode 的独立插件源码与发行协作仓库。主程序与通用扩展合同在 [WeCode](https://github.com/TheShy715/wecode)；主程序的发行资产在 [wecode-release](https://github.com/TheShy715/wecode-release)。本仓库不复制宿主源码，也不代替宿主的受管安装库。

## 当前插件

| 插件 | 类型 | 状态 |
| --- | --- | --- |
| [Magpie](plugins/wecode.magpie/README.md) | 模型供应商 | [0.1.1 · macOS Apple Silicon](https://github.com/TheShy715/wecode-plugins/releases/tag/wecode.magpie-v0.1.1)；已验证受管安装、真实模型发现及会话接续 |

发布页提供安装包和校验文件。源码目录不是安装包，本仓库也不是 WeCode 的远程插件市场。

## 仓库结构

```text
wecode-plugins/
├── plugins/                  # 当前宿主合同的插件，一插件一目录
│   └── wecode.magpie/        # 首个模型供应商插件（独立实现）
├── docs/
│   └── authoring.md          # 目录、构建、发行与验收约定
├── CONTRIBUTING.md
└── README.md
```

插件源码、打包输入、构建产物和宿主安装快照分别管理。实际新增插件时按[作者规范](docs/authoring.md)建立所需目录；不创建无内容的框架，不提交二进制、真实凭据或用户数据。

## 安装与开发

开发者先阅读对应宿主版本的[公开插件文档](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/README.md)、[包与实例](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/packages.md)、[进程服务合同](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/services.md)及[模型策略](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/strategies.md)。使用兼容的宿主和目标平台构建实际包根，再走宿主已有的安装、启用及验证路径。安装不负责编译源码。

开发者可按 [Magpie 构建说明](plugins/wecode.magpie/README.md#从源码构建候选)生成本平台的受管包。不提供远程一键安装；其他平台未提供预编译安装包。

## 贡献

见 [CONTRIBUTING.md](CONTRIBUTING.md)。仓库为公开可见；内部服务细节、凭据、私人材料以及未获许可的代码不得提交。公开可见不等于已经授予开源再分发许可。
