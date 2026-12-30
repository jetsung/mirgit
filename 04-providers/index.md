# 平台提供商

MirGit 内置七类平台适配器（`src/providers/`），同一平台可添加多个条目。 每个条目包含：名称（全局唯一）、平台类型、访问地址（`web_url`）、API 基址 （`base_url`）、用户名（`username`）、访问令牌（`token`），以及部分平台专用的 「网页令牌」（AtomGit）与「团队前缀」（Codeup）；按平台可维护「组织名映射」。

## 平台总览

| 平台（类型值） | 访问地址 / API 基址 | 鉴权头 | 推送镜像载体 | 上游 API |
| --- | --- | --- | --- | --- |
| Gitea（`gitea`） | 默认 `https://gitea.com`，可改 | `Authorization: token <t>` | ✅ | [上游平台 API](<https://mirgit.gcli.cn/API/index.md#3-gitea>) |
| Forgejo（`forgejo`） | 默认 `https://codeberg.org`，可改 | `Authorization: token <t>` | ✅ | [上游平台 API](<https://mirgit.gcli.cn/API/index.md#4-forgejo>) |
| GitLab（`gitlab`） | 默认 `https://gitlab.com`，可改 | `PRIVATE-TOKEN: <t>` | ✅ | [上游平台 API](<https://mirgit.gcli.cn/API/index.md#5-gitlab>) |
| GitHub（`github`） | **固定** `https://github.com` / `https://api.github.com` | `Authorization: token <t>` | ❌ | [上游平台 API](<https://mirgit.gcli.cn/API/index.md#6-github>) |
| AtomGit（`atomgit`） | **固定** `https://atomgit.com` / `https://api.atomgit.com/api/v5` | `Authorization: Bearer <t>` | ✅（需网页令牌） | [上游平台 API](<https://mirgit.gcli.cn/API/index.md#7-atomgit>) |
| CNB（`cnb`） | 默认 `https://cnb.cool`，可改 | `Authorization: <t>`（无前缀） | ❌ | [上游平台 API](<https://mirgit.gcli.cn/API/index.md#8-cnb>) |
| 云效 Codeup（`codeup`） | **固定** `https://codeup.aliyun.com` / `https://openapi-rdc.aliyuncs.com` | `x-yunxiao-token: <t>` | ❌ | [上游平台 API](<https://mirgit.gcli.cn/API/index.md#9-codeup>) |

- **地址预设**：添加平台时 GitHub / AtomGit / Codeup 的访问地址与 API 基址固定 只读；其余平台预填默认可改地址（自建实例填自己的站点地址）。切换平台类型会 清空表单其余字段并回填对应地址预设。
- **编辑限制**：编辑已有平台时，平台类型、访问地址、API 基址只读不可变更 （后端同样忽略草稿中的这三项）；需要更换只能删除后重建。
- **推送镜像载体**：只约束「源仓库」能否配置推送镜像——GitHub / CNB / Codeup 的仓库编辑弹窗不出现「仓库镜像」页签，但它们**仍可作为其他平台仓库的镜像 目标**（写入由源平台发出，目标侧只需仓库存在或可创建）。
- **仓库过滤**：列表只返回当前令牌用户拥有且具备**管理权限**的仓库 （Gitea/Forgejo/GitHub `permissions.admin`、AtomGit `permission.admin`、 GitLab `min_access_level=40`）。展示路径统一为 `owner/repo` 全路径（支持子群组）。

## 各平台配置要点

### Gitea / Forgejo

- 自建或官方实例均可；API 基址可填站点根或带 `/api/v1`（自动归一化）。
- 令牌需要仓库读写权限；删除仓库需对应删除权限；迁移仓库需仓库管理员权限。 Forgejo 为独立实现（已从 Gitea 硬分叉），端点当前与 Gitea v1 一致。
- 推送镜像创建载荷固定 `interval = "0"`（不做周期重推）且 `sync_on_commit = true` （提交触发同步）；写操作失败文案透传平台响应体原因（管理员策略、地址白名单、 权限不足等）。

### GitLab

- 令牌需 **`api` scope**（只读 scope 会导致写操作 403）；删除需 Owner 权限 （删除返回 202 即成功，项目进入回收站）；迁移需 `api` scope 且通常需要 Owner 权限（目标命名空间用多段路径原样提交）。
- 路径参数整体 URL 编码（`/` → `%2F`）；owner 非配置用户名时经 `/namespaces` 匹配 `namespace_id`。主页（website）字段 GitLab 不支持更新。

### GitHub

- 令牌需仓库读写权限；删除仓库需 `delete_repo` scope（或细粒度令牌 Administration: write）；仓库改名后删除请求会跟随 301/307 重定向。
- 迁移仓库需 admin 权限（经典令牌 `repo` scope 或细粒度令牌 Administration: write）；迁移到个人账号需对方接受。
- GitHub Enterprise 自建实例请在 API 基址补 `/api/v3`（表单预设固定为官方时， GHE 请用对应自建配置）。

### AtomGit

- 需填写 API 令牌（`Authorization: Bearer`）。**推送镜像的创建 / 删除走网页端 内部 API**，还需填写「网页令牌」（`web_token`，从浏览器 F12 中 web-api 请求头 复制）；缺少网页令牌时添加镜像会被拦截并提示。
- 项目寻址一律用仓库 URL 路径段 `path`（可与显示名 `name` 不同，如显示名 `FlowAnvil` 对应路径 `.github`）；归属取 `namespace.path`（仓库创建者 `owner.login` 在转移后不更新，不作为寻址依据）。
- 创建推送镜像受平台限速：**滑动一分钟内最多 5 次创建**，客户端在发起前主动 排队等待窗口释放；**单仓同时最多 5 条推送镜像**，已达上限时「添加」禁用， 「移除」仍可用。
- 迁移仓库需仓库管理权限，目标组织需存在且当前用户对其有权限；仓库按 URL 路径段 `path` 寻址。

### CNB

- 令牌需 `repo-basic-info:r` 等 scope（scope 不足时平台回 **401** 而非 403， 错误提示同时覆盖 401/403）。
- 删除仓库需 `repo-delete:rw`，并携带 `x-cnb-identity-ticket` 请求头（应用恒发 空值占位）。CNB 将「通过 Open API 删除组织下资源」归入危险操作且**默认关闭**： 需到 `https://cnb.cool/<组织>/-/settings/groupControl` 开启（删除确认窗提供 说明与一键跳转）。
- 迁移仓库需 `repo-manage:rw` 与 `repo-code:rw`（不发送 identity ticket 请求头）。

### Codeup（阿里云云效）

- 鉴权 `x-yunxiao-token`，请求自动附带 `Referer` / `Origin`。建仓按 「组织 → 群组 → 仓库」三步解析；多段 owner 未命中群组时直接报错。
- **团队前缀**：Codeup 仓库真实路径首段是团队/组织名（如 `团队/org/repo`）， 可在此填写前缀以补全镜像目标路径与自动建仓；留空时退回 `<用户名>/<仓库名>`。
- 更新使用 `PUT`；删除按「仓库名 + 完整归属路径」解析内部数字 id，响应体需 `result == true` 才算成功。
- 迁移按内部数字 id 解析源组织、源仓库与目标代码组（多段目标经目标组织 namespace 查询），目标代码组需存在；2xx 且 `success`/`result` 非布尔 `false` 才算成功。

## 镜像目标路径与组织映射

- **默认目标路径**：以源仓库当前归属为 owner——一般平台 `<源归属>/<仓库名>`； Codeup 为 `<团队前缀>/<源归属>/<仓库名>`（前缀留空退回两段）。源归属缺失时 回退目标平台用户名；源仓库路径段优先取 `path`，缺失回退 `name`。
- **已有镜像回填**：镜像 URL 主机与目标平台 git 主机一致即认领（忽略 `user:token@` 凭据段），并按 URL 路径回填实际目标路径。
- **组织名映射**（`org_map`）：按平台配置「源组织=目标组织」，推导目标路径时 仅替换归属首段（如 `idev=idevsig`）；子群组段不替换。
- **批量设置镜像**：勾选多个仓库后可在「批量设置镜像」弹窗按目标平台逐仓库 串行执行（仅更新密钥 / 添加-追加 / 添加-清空原有，可选同时创建目标仓库）。

> [!TIP]
>
> **令牌与权限排查**
>
> 平台返回的原始错误信息会透传到界面（含响应体中的 `message` / `detail` / `error` 等原因）；权限不足（401/403）时提示后附该操作所需的权限或 scope。 常见问题：令牌 scope 缺失（CNB 回 401）、GitLab 使用只读令牌、GitHub 缺少 `delete_repo`、AtomGit 未填网页令牌、CNB 组织管控未开启。
