# MirGit

MirGit 是多平台 Git 仓库纯 API 管理器：把 Gitea、Forgejo、GitLab、GitHub、 AtomGit、CNB、云效 Codeup 七类 Git 托管平台聚合到一个界面，统一查看仓库、 编辑元数据、迁移归属、管理推送镜像与目标仓库生命周期（校验 / 建仓 / 删除）。所有仓库 操作仅通过远程平台 REST API 完成，**绝不执行本地 `git` 命令**；服务端不执行 任何外部命令。前端为 Astro 构建的多页静态站点（编译期经 rust-embed 嵌入二进制）， 单二进制 + SQLite 即可运行。

## 能力一览

- **多平台接入**：同一应用可配置多个平台条目（官方站点或自建实例），每个条目 包含名称、平台类型、站点地址、API 基址、用户名与访问令牌；GitHub / AtomGit / Codeup 地址固定，Gitea / Forgejo / CNB / GitLab 提供默认可改地址。
- **仓库列表**：自动分页拉取当前令牌用户拥有且具备管理权限的仓库，缓存至 SQLite 重启秒开；支持搜索过滤、单列排序与批量勾选。
- **元数据编辑**：编辑描述、主页与可见性并直推上游平台；删除远端仓库需二次确认 （CNB 附组织管控开关说明与一键跳转）；可将仓库迁移到其他用户/组织（支持多段 归属路径，迁移与删除互斥）。
- **推送镜像管理**：AtomGit / Gitea / Forgejo / GitLab 支持配置推送镜像—— 单仓行内添加 / 移除、目标仓库自动检测与建仓、组织名映射、批量设置镜像； GitHub / CNB / Codeup 仓库不能作为镜像载体，但可作为其他平台的镜像目标。
- **异步与限流退避**：平台请求在 tokio 任务中执行，进度经 SSE 推送；命中速率 限制自动指数退避（3s → 20s 封顶，累计不超过 2 分钟）。
- **安全**：管理员口令 Argon2id 哈希存储 + 会话 Cookie 鉴权；令牌在界面与日志中 一律脱敏（仅末 4 位可见）。
- **单二进制部署与 PWA**：前端静态资源编译期嵌入；提供官方镜像 `ghcr.io/jetsung/mirgit:latest`、Dockerfile 与 compose 编排；内置 Web App Manifest 与仅缓存静态资源的 Service Worker，可安装到桌面/主屏。

## 阅读路径

| 我想…… | 看这里 |
| --- | --- |
| 尽快跑起来 | [快速开始](<https://mirgit.gcli.cn/02-getting-started/index.md>) |
| 配置监听 / 数据目录 / 管理员口令 | [配置参考](<https://mirgit.gcli.cn/03-configuration/index.md>) |
| 添加各平台条目与令牌权限 | [平台提供商](<https://mirgit.gcli.cn/04-providers/index.md>) |
| 查看上游平台接口与字段约定 | [上游平台 API](<https://mirgit.gcli.cn/API/index.md>) |
| 对接 REST API 或二次开发 | [REST API](<https://mirgit.gcli.cn/05-api/index.md>) / [本地开发](<https://mirgit.gcli.cn/06-development/index.md>) |
| 了解代码结构 | [架构设计](<https://mirgit.gcli.cn/01-architecture/index.md>) |
| 阅读完整功能规范 | [功能规范（SPEC）](<https://mirgit.gcli.cn/SPEC/index.md>) |
