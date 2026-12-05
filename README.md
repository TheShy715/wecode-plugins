# WeCode Plugins

WeCode 的独立插件源码与发行协作仓库。主程序与通用扩展合同在 [WeCode](https://github.com/TheShy715/wecode)；主程序的发行资产在 [wecode-release](https://github.com/TheShy715/wecode-release)。本仓库不复制宿主源码，也不代替宿主的受管安装库。

## 当前插件

| 插件 | 类型 | 状态 |
| --- | --- | --- |
| [Magpie](plugins/wecode.magpie/README.md) | 模型供应商 | [0.1.2 · macOS Apple Silicon](https://github.com/TheShy715/wecode-plugins/releases/tag/wecode.magpie-v0.1.2)；支持本机一键发现；已验证受管安装、实际模型发现及会话接续 |
| [企业微信智能机器人](plugins/wecode.wecom-bot/README.md) | Agent 消息渠道 | 本地源码候选，未公开发行；受验版本及平台见插件说明，商业账号验收使用专用测试 Bot |

[官方插件清单](catalog.json)按精确版本、宿主能力和目标平台列出可下载制品。源码目录不是安装包，本仓库也不是插件市场。

支持官方分发入口的 WeCode 开发版：运行 `wecode plugins` 搜索、选择并安装；也可用 `wecode plugins install magpie` 直接安装并启用。宿主旧发行版不会因清单上线而自动得到这条命令。仅需手工安装时，见[Magpie 说明](plugins/wecode.magpie/MAINTAINING.md#手工下载发行版)。

## 仓库结构

```text
wecode-plugins/
├── catalog.json              # 官方发行清单，指向已发布的实际资产
├── plugins/                  # 当前宿主合同的插件，一插件一目录
│   ├── wecode.magpie/        # 独立模型供应商插件
│   └── wecode.wecom-bot/     # 独立企微智能机器人插件（本地候选）
├── docs/
│   └── authoring.md          # 目录、构建、发行与验收约定
├── CONTRIBUTING.md
└── README.md
```

插件源码、打包输入、构建产物和宿主安装快照分别管理。实际新增插件时按[作者规范](docs/authoring.md)建立所需目录；不创建无内容的框架，不提交二进制、真实凭据或用户数据。

## 安装与开发

开发者先阅读对应宿主版本的[公开插件文档](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/README.md)、[包与实例](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/packages.md)、[进程服务合同](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/services.md)及[模型策略](https://github.com/TheShy715/wecode/blob/c721ad54593d54708c190c3c04b1ad625c456856/docs/plugins/strategies.md)。使用兼容的宿主和目标平台构建实际包根，再走宿主已有的安装、启用及验证路径。安装不负责编译源码。

开发者可按 [Magpie 构建说明](plugins/wecode.magpie/MAINTAINING.md#从源码构建候选)生成本平台的受管包。构建本地包不会自动登记为公开制品。

## 贡献

见 [CONTRIBUTING.md](CONTRIBUTING.md)。仓库为公开可见；内部服务细节、凭据、私人材料以及未获许可的代码不得提交。公开可见不等于已经授予开源再分发许可。
