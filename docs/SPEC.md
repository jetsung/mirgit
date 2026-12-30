# MirGit 功能规范（SPEC）

本文件是 MirGit 的**完整功能规范**，与实现语言、框架无关：任何编程语言依据本文件
即可复刻一个行为一致的应用。实现侧的工程约束（Rust 特定、crate 选型等）见
[AGENTS.md](https://github.com/jetsung/mirgit/blob/dev/AGENTS.md)；两者冲突时，功能行为以本文件为准。

---

## 1. 产品定位

MirGit 是**多平台 Git 仓库的纯 API 管理器**：

- 通过远程平台 REST API 读取仓库元数据、更新仓库设置、校验/创建目标仓库；
- **绝不执行本地 `git` 命令**（clone/push 等）；服务端**零子进程**：打开外部链接由
  前端 `window.open` 完成，后端 `/api/open-in-browser` 仅校验并回传目标 URL；
- 定位是"服务端配置"：配置源平台使其原生完成同步，或确保目标仓库存在且权限正确；
- Web 应用：浏览器访问的 SPA；任何请求与交互不阻塞界面响应；
- 同时提供 **MCP（Model Context Protocol）服务**（根路径 `/mcp`，无状态 Streamable HTTP）：
  让 AI 客户端以工具/资源方式读取与管理仓库、镜像与全局设置，与 Web 端共享同一业务执行路径
  （限流退避、互斥标志、缓存写路径、SSE 事件与脱敏规则一致），见 §10。

## 2. 配置存储

- 载体：**数据库**（默认 SQLite `<data_dir>/mirgit.db`；可通过 `database_url` /
  `MIRGIT_DATABASE_URL`（兼容通用别名 `DATABASE_URL`，`MIRGIT_` 优先）使用
  PostgreSQL 或 MySQL，URL 形如 `postgres://…`、`mysql://…`、`sqlite://<路径>?mode=rwc`）；
  平台条目、全局设置与
  管理员口令哈希落库，不读写本地 JSON 配置文件；仓库缓存见 §3。
- 各后端维护各自的迁移脚本（`sqlite` / `postgres` / `mysql` 目录）；启动时按后端执行迁移。
- 平台条目结构见 §4；全局设置（如 `request_timeout_secs`、`mcp_token`）以键值形式存放。
  其中 `mcp_token` 为设置页生成的访问令牌（只保存在数据库，不提供环境变量/配置文件入口；
  同时用于 MCP 与 REST API 的 Bearer 认证，见 §10.3）。
- **向后兼容**：新增字段必须容许缺失（缺省值）；未知键忽略。

## 3. 仓库缓存

- 主数据：数据库 `repo_cache` 表（按 `platform_id` 每平台一行，值为仓库摘要 JSON 数组），
  未配置任何缓存服务时仅使用该表，无需额外组件。
- 可选同步缓存：通过 `cache_url` / `MIRGIT_CACHE_URL`（兼容通用别名 `REDIS_URL`，
  `MIRGIT_` 优先）配置 Redis / Valkey（URL 支持 `redis://`、`rediss://`、`valkey://`、
  `valkeys://`，Valkey scheme 归一化为 Redis 协议）后，全部平台缓存同步存于
  Hash `mirgit:repo_cache`（field = `platform_id`，value = 仓库摘要 JSON）。
- 写路径顺序：**先写数据库（入库）→ 再同步更新 Redis / Valkey（HSET / HDEL）→
  再向前端推送数据**；Redis 写失败仅告警、不回滚已入库数据；数据库写失败则上抛
  （删除仓库与迁移仓库的写库失败场景回滚内存）。
- 进程内 `repos_cache` 始终是全量读热缓存：启动时从数据库全量加载（真源），
  配置 Redis / Valkey 时用数据库内容原子回填（`DEL` + `HSET` 事务，清除陈旧字段）；
  切换平台立即显示。
- 每平台一份快照；**刷新成功 / 仓库详情更新 / 仓库删除 / 仓库迁移 / 镜像列表更新后**覆写；拉取失败不写。
- 删除平台时数据库缓存行与 Redis / Valkey 字段一并删除；已配置缓存服务但启动时
  连接失败则启动报错（不静默降级）。

## 4. 平台支持

应用抽象统一的能力集，每个平台一份实现：

| 能力 | 语义 |
| --- | --- |
| fetch_repos | 分页拉取**当前令牌用户拥有的仓库**直到空页；**只保留有管理权限的仓库** |
| get_repo_details | 单仓库详情（不存在返回 404 语义） |
| repo_exists | 目标仓库存在性（200/404） |
| update_repo_metadata | 更新 description / 主页 / 可见性 |
| create_repo | 建仓：owner 等于配置用户名走个人端点，否则组织/群组端点 |
| delete_repo | 删除仓库（**不可逆**，UI 侧必须先二次确认）；每个平台都必须各自实现 |
| transfer_repo | 将仓库转移给指定用户/组织（支持多段归属路径）；每个平台都必须各自实现 |

列表展示统一使用 **`org/repo` 全路径（含子孙级）**：
Gitea/Forgejo/GitHub 用 `full_name`；GitLab/Codeup 用 `path_with_namespace`
（**Codeup 例外**：剥离首段组织名，仅剥离显示层，数据层保留完整归属路径）；
AtomGit 用 `full_name`；CNB 用 `path`。owner 段缺失时由请求路径或命名空间回退推导。

### 4.1 Gitea
- API 根 `{base_url}/api/v1`（base_url 站点根或含 `/api/v1`，自动归一化）
- 鉴权 `Authorization: token <t>`
- 列表 `GET /user/repos?page=&limit=`；详情/存在性 `GET /repos/{owner}/{repo}`；
  更新 `PATCH /repos/{owner}/{repo}` `{description, website, private}`；
  建仓 `POST /user/repos` 或 `POST /orgs/{owner}/repos` `{name, private, auto_init}`
- 权限过滤：`permissions.admin == true`
- 删除仓库 `DELETE /repos/{owner}/{repo}`（204 即成功；路径段按需转义）
- 迁移仓库 `POST /repos/{owner}/{repo}/transfer` `{new_owner}`（2xx 即成功；需仓库管理员权限；**未实测**）
- 推送镜像：列表 `GET /repos/{owner}/{repo}/push_mirrors`；创建
  `POST /repos/{owner}/{repo}/push_mirrors` `{remote_address, remote_username, remote_password, interval, sync_on_commit}`；
  删除 `DELETE /repos/{owner}/{repo}/push_mirrors/{remote_name}`。
  **`interval` 是平台必填**：服务端先 `time.ParseDuration` 校验，缺省（空串）直接 400，
  本项目**恒发 `"0"`**——`0` 既绕过实例下限（判定条件 `interval != 0 && interval < Mirror.MinInterval`）
  又不进周期队列（条件 `interval != 0`），即**不做周期重推**；同步完全由 `sync_on_commit`
  触发，故其**恒为 `true`**，不得由目标平台的网页令牌（AtomGit 专有概念）推导——
  两者同时为假会得到一条永不推送的僵尸镜像。`remote_address` 不得含凭据，
  凭据拆进 `remote_username`/`remote_password`。

### 4.2 Forgejo
- 与 Gitea 同构（源自同一 v1 API），但**独立实现**：Forgejo 已与 Gitea 硬分叉，
  允许未来接口/字段差异各自演进；行为当前同 §4.1（含删除仓库 `DELETE /repos/{owner}/{repo}` 与迁移仓库 `POST /repos/{owner}/{repo}/transfer`）。
- 推送镜像契约同 §4.1（含 `interval` 恒 `"0"`、`sync_on_commit` 恒 `true`）；
  Forgejo 把「`interval` 解析失败」与「短于 `Mirror.MinInterval`」合并为同一个 400 分支，
  且额外校验 `remote_address` **不得内嵌凭据**（含 `user:token@` 会被直接拒绝）。

### 4.3 GitHub
- API 根 `https://api.github.com`；GHE 自建 `{base}/api/v3`
- 鉴权 `Authorization: token <t>` + `Accept: application/vnd.github.v3+json`
- 列表 `GET /user/repos?page=&per_page=`；详情/存在性 `GET /repos/{owner}/{repo}`；
  更新 `PATCH /repos/{owner}/{repo}` `{description, homepage, private}`；
  建仓 `POST /user/repos` 或 `POST /orgs/{owner}/repos` `{name, private, auto_init}`
- 权限过滤：`permissions.admin == true`
- 删除仓库 `DELETE /repos/{owner}/{repo}`（**须跟随 301/307**：仓库改名后平台以重定向
  给出新路径，不跟随会把删除请求丢在旧地址上；令牌需 `delete_repo` scope
  或细粒度令牌 Administration: write）
- 迁移仓库 `POST /repos/{owner}/{repo}/transfer` `{new_owner}`（202 即受理；跟随 307 重定向；
  需仓库 admin 权限——经典令牌 `repo` scope 或细粒度 `Administration: write`；迁移到**个人账号**
  需对方接受后才完成；**未实测**）

### 4.4 AtomGit
- API 根 `https://api.atomgit.com/api/v5`
- 鉴权 `Authorization: Bearer <t>`
- 列表 `GET /user/repos?page=&per_page=`（响应 `private` 为布尔、归属在 `namespace.path`）；
  **响应中的 `path` 为仓库 URL 路径段，可与显示名 `name` 不同**（如 `name=UniDNS`、`path=unidns）。
  镜像场景（目标仓库路径初值、镜像 URL、推送镜像 list/create/delete 的源项目标识、源仓库网页地址）
  一律使用 `path`，缺失时回退 `name`；**详情/更新/删除等其余操作同样用 `path`**——`name` 是显示名
  （如 `FlowAnvil` 对应 URL 段 `.github`），用它寻址会 404。更新载荷的 `name` 字段是显示名，
  由 provider 先取一次详情回填，不把显示名改成路径段。
- **归属取 `namespace.path`（`full_name` 首段），不是 `owner.login`**：AtomGit 的 `owner` 是仓库创建者，
  仓库转移到其他用户/组织后它不变，用它寻址可能命中同名的旧项目（详情/镜像列表/删除都会错）。
  `namespace` 缺失时按 `full_name` 去掉末段推导。刷新仓库列表后，镜像目标初值随之更新——
  所有平台的目标行都以源仓库当前归属为 owner（Codeup 有团队前缀时为 `<团队前缀>/<源归属>/<仓库名>`，
  其余平台为 `<源归属>/<仓库名>`；源归属缺失时才退回目标平台用户名）；
  已存在的推送镜像仍按其 URL 路径回填、保持原地址。
- 详情/存在性 `GET /repos/{owner}/{repo}`；
  更新 `PATCH /repos/{owner}/{repo}`（载荷依据上游 AtomGit OpenAPI「更新仓库设置」：
  `{name 必填, description, homepage, private 布尔}`）
- **推送镜像**：列表 `GET /repos/{owner}/{repo}/push_remote_mirrors`（响应含
  url/force/is_private/失败次数/时间戳）；**创建**走网页端内部 API
  `POST web-api/api/v2/projects/{数字 project id}/push_remote_mirrors`
  （载荷 `{project_id: 数字 id, url: base64(带凭据目标URL), force}`；需**网页令牌**鉴权 +
  浏览器 UA/Referer/Origin 过 WAF）。**项目必须用数字 id 寻址**（取 `GET /repos/{owner}/{repo}`
  的 `id`）：路径形式 `{owner}%2F{repo}` 在仓库名含点（如 `.github`）时会被 CloudWAF 拦成
  **418 teapot**，删除端点同理；列表随镜像加载同步到仓库缓存的
  `push_mirrors` 字段并落盘，支持弹窗内手动刷新。
  **创建推送镜像受平台速率限制：滑动一分钟内最多 5 次**——客户端在发起创建前主动排队
  （窗口已满则等到最早一次移出窗口再发），而非撞上限后被平台拒绝；该窗口跨仓库、
  跨次操作共享计数（一次点「添加」只对单个平台创建一条镜像，不再有批量分块）；
  超出限额的请求在发出前等待限额释放，等待期间向 UI 回报进度。
  另有一条**总量限制：单个仓库同时最多存在 5 条推送镜像**（与「每分钟 5 次」是两回事——
  前者数的是仓库里的镜像条数，后者数的是一分钟内的创建请求数）。已有 5 条时客户端
  **不再发起任何创建**（既省去一次必然被拒的请求，也不白占每分钟额度），并提示
  「先移除一条再添加」；条数按已加载的镜像列表统计，列表未加载时不拦截
  （那时创建按钮本就禁用）
- 建仓 `POST /user/repos` 或 `POST /orgs/{owner}/repos`
  `{name, path, public, auto_init, default_branch: "main", description}`（`public` 数字、与 private 取反）
- 权限过滤：单数 `permission.admin == true`
- 删除仓库 `DELETE /repos/{owner}/{repo}`（**已实测有效**：真实删除成功返回 2xx）
- 迁移仓库 `POST /repos/{owner}/{repo}/transfer` `{new_owner}`（仓库寻址用 `path`，缺失回退 `name`；
  Bearer 鉴权；**未实测**）

### 4.5 GitLab
- API 根 `{base_url}/api/v4`
- 鉴权 `PRIVATE-TOKEN: <t>`
- 列表 `GET /projects?membership=true&min_access_level=40&page=&per_page=`
  （**服务端过滤 Maintainer+**；项目路径参数中 `/` 编码 `%2F`；支持子群组）
- 详情/存在性 `GET /projects/{url-encoded path}`；
  更新 `PUT /projects/{path}` `{description, visibility}`（`"private"`/`"public"`；**令牌需 `api` scope**）
- 建仓 `POST /projects` `{name, path, description, visibility, namespace_id?}`：
  owner 为配置用户名时省略 `namespace_id`；否则经
  `GET /namespaces?search=` 按 `full_path` 大小写不敏感匹配
- 删除仓库 `DELETE /projects/{url-encoded path}`（**202 即成功**；删除后项目进入回收站，
  需令牌 `api` scope 且当前用户为 Owner）
- 迁移仓库 `PUT /projects/{url-encoded path}/transfer` `{namespace}`（目标为路径字符串，
  多段路径原样放在 JSON 体内；需令牌 `api` scope 且当前用户对项目与目标命名空间有权限（通常 Owner）；
  **未实测**）

### 4.6 CNB
- API 根 `https://api.cnb.cool`
- 鉴权 `Authorization: <t>`（无 Bearer 前缀）+ `Accept: application/vnd.cnb.api+json`
- 列表 `GET /user/repos?page=&page_size=`（**当前令牌用户的仓库**；注意 `/{owner}/-/repos`
  会按 owner 字面拉取，owner 必须来自配置用户名）；响应 `path` 即 `org/repo` 全路径
- 详情/存在性 `GET /{owner}/{repo}`（**令牌需含 `repo-basic-info:r` 等 scope**，否则 403）；
  更新 `PATCH /{owner}/{repo}` `{description, visibility}`
- 建仓 `POST /{owner}/-/repos` `{name, description, visibility}`（`"public"`/`"private"`）
- 删除仓库 `DELETE /{owner}/{repo}`（**路径无 `/-/` 段**，与建仓不同形）；
  **必须携带 `x-cnb-identity-ticket` 请求头，值为空也要发**——缺该头平台直接拒绝删除；
  应用内不做微信授权，故恒发空值占位。需令牌 `repo-delete:rw`；
  **scope 不足时 CNB 回的是 401**（`{"detail":"Authentication error: Access denied. Not enough scope. …","status":401}`）
  而非 403，权限提示须同时覆盖 401/403 并原样透传 `detail`。
  **删除被拒的常见原因是组织管控**：CNB 把「通过 Open API 删除组织下资源」归入「危险操作」且默认关闭，
  未开启时删除必然失败。设置页为 `https://cnb.cool/<组织>/-/settings/groupControl`
  （多级归属取路径首段的顶层组织）。应用侧的做法：删除确认窗**多一行说明 + 一键跳转该设置页**，
  失败提示里也点名这个开关（详见 §6.11）。
- 迁移仓库 `POST /{owner}/{repo}/-/transfer` `{source, target}`（`source` 为 `owner/repo`、
  `target` 为目标归属；需 `repo-manage:rw` 与 `repo-code:rw`；不发送删除专用的 identity ticket 头；
  **未实测**）

### 4.7 Codeup（阿里云云效）
- API 根 `https://openapi-rdc.aliyuncs.com`
- 鉴权 `x-yunxiao-token: <t>`，且必须带 `Referer`/`Origin: https://codeup.aliyun.com`
- 组织列表 `GET /oapi/v1/platform/organizations?perPage=100`（组织 `id` 为字符串）
- 群组列表 `GET /oapi/v1/codeup/organizations/{orgId}/namespaces`
  （按 `pathWithNamespace`/`fullPath` 大小写不敏感匹配完整 owner 路径）
- 仓库列表 `GET /oapi/v1/codeup/organizations/{orgId}/repositories?page=&pageSize=`
  （合并全部组织；可见性 `visibility` 字符串或数字级别 0 私有/10 企业内/20 开源；
  网页地址由 `httpUrlToRepo` 去 `.git` 推导）
- 建仓 `POST /oapi/v1/codeup/organizations/{orgId}/repositories`
  `{name, path, namespace_id, visibility_level, description}`（三步：组织→群组→建仓；
  owner 为多段路径时必须命中对应群组，**查不到群组直接报错**，不得带空 `namespace_id`
  把仓库静默建到组织根；owner 为单段时才省略群组查询、传 `null`）
- **不支持推送镜像（仅指作为镜像源）**：Codeup 的仓库不能挂推送镜像，其编辑弹窗**不出现
  「仓库镜像」页签**；Codeup **仍可作为其他平台仓库的镜像目标**（与 GitHub/CNB 一样照常出现在目标表格里，
  写入由源平台发出，Codeup 侧只需要仓库存在或可建仓）
- 更新 `PUT /oapi/v1/codeup/organizations/{orgId}/repositories/{repoId}`（**PUT，PATCH 不可用**）
- 删除仓库 `DELETE /oapi/v1/codeup/organizations/{orgId}/repositories/{repoId}`：
  **路径要的是内部数字 id 而非 `owner/repo`**，故先按「仓库名 + 完整归属路径」在组织仓库列表里
  解析出 id（匹配不到即报错、**不发起任何 DELETE**，防同名不同群组误删）；
  云效写操作会在权限不足时回 **200 + `{"result":false}`**，因此 2xx 还必须校验 `result == true`
  才算删除成功，否则取 `errorMessage`/`message`/`errorCode` 作为原因上抛。
- **显示路径剥离首段组织名**（组织与内部群组常同名，`jetsung/jetsung/x` 显示为 `jetsung/x`）；
  数据层保留完整归属路径供 API 调用
- 迁移仓库 `POST /oapi/v1/codeup/organizations/{orgId}/repositories/transfer` `{groupId, repositoryId}`：
  先解析源组织与源仓库内部数字 id，目标多段归属经目标组织 namespace 解析群组 id、单段用目标组织 id
  （解析不到即报错且零 POST）；2xx 响应体 `success`/`result` 为布尔 `false` 时上抛；**未实测**

## 6. 用户界面

### 6.1 主页面与布局
- 页面布局：两栏 + 顶栏：左侧平台栏 / 顶部栏 / 中央仓库表；
  **没有独立的右侧编辑器面板**——仓库编辑统一经右键菜单「编辑」打开的仓库编辑弹窗（§6.7）。
- 亮色主题；中文界面。
- **可点击控件的鼠标指针**：界面上**所有按钮类控件**（含页签、可点击标签、下拉框）
  以及仓库表的**可排序列头**，鼠标悬停时指针统一变为**手型（点击手势）**，鼠标移开后恢复普通箭头；
  禁用状态的按钮不额外处理（沿用同一手势提示）。

### 6.2 左侧平台栏
- 顶部：标题「平台」+ 平台列表（`名称 (类型)` 一行条目）+ 选中平台的
  站点/API/Token（脱敏）信息；内容随视口高度滚动。
  **滚动区内没有常显的「添加平台」按钮**——添加入口统一在左下角设置菜单（见 §6.7）。
- **信息字段名强调**：「站点：」「API：」「Token：」三个字段名使用加粗样式（`strong`），值保持弱化次要样式，长 URL 支持换行。
- **底部（左下角）固定按钮区**：仅保留「设置」入口（三横图标，无文字），固定在左下角不随列表滚动；
  点击后在原位浮出菜单（见 §6.7）；「添加平台」「退出登录」均已移入该菜单。
- 侧栏宽度可拖动调整：**最小 200、最大不超过主窗体宽度的 1/3**（保证仓库列表区始终有足大行宽）。
- **平台列表支持拖拽排序**：长按左键拖动某平台条目到目标位置后松开即切换顺序
  （拖动中条目半透明、悬停目标上缘显示插入位置指示线；拖到自身不产生任何动作）；
  排序结果立即生效并**落盘持久化**（下次启动保持该顺序；保存失败回滚内存顺序并提示）。
- **右键平台条目**：菜单「访问 / 编辑 / 删除」——
  「访问」用浏览器打开站点地址（未填时置灰）；编辑/删除见 §6.5。

### 6.3 顶部栏
- `平台：X` | 刷新 | 瞬时消息。无静态状态文字（Ready/Loading 不出现）。
- 「刷新」触发当前平台的仓库拉取；**选择平台不自动拉取**（仅切换缓存视图）；
  **切换平台不弹 toast**（切换是轻量操作，toast 会冻结交互打断连续切换），
  仅顶栏瞬时消息提示缓存状态；toast 只由「刷新」等主动拉取触发。
- **页面重载后选中状态恢复**：WebView「重新加载」会清空前端状态，但**后端的平台选中状态是
  唯一真源**——前端初始化时经 `get_selected_platform` 恢复选中平台（侧栏高亮、顶栏 `平台：X`
  与仓库列表缓存视图三者一致），不得出现「平台未选择却有列表内容」的错位；
  后端无选中平台时（应用刚启动）列表自然为空。
- **刷新进行中**：顶栏不设独立加载指示，改由**长驻（sticky）toast** 提示「正在刷新仓库列表…」；
  toast 同源全屏拦截层冻结底层交互（含弹窗），拉取结果（成功/失败）toast 到达时顶替之；
  刷新按钮在拉取期间保持禁用（防重复触发）。
- **瞬时消息截断与悬停全文**：刷新按钮右侧的瞬时消息超出可用宽度时截断显示（`truncate()`），避免挤出其他顶栏控件；鼠标悬停以 tooltip 显示完整内容（类似 HTML `title`），对普通提示与错误消息均生效。

### 6.4 中央仓库表
- **仓库勾选与批量入口**：表格首列为勾选框（批量操作集，按 `full_name` 键控）——普通单击切换单行；**Shift+单击**以起点行到当前行（含两端、按当前排序可见行序）圈定进勾选集（只追加不取消，不影响圈外行）；搜索过滤**不清除**既有勾选（被过滤隐藏的勾选仓库仍计入），切换平台时清空。表格上方工具行（搜索框右侧）有「批量设置镜像」按钮：**勾选集为空时禁用**（悬停提示需先勾选仓库），可用时点击打开批量设置镜像弹窗（见 §6.7 镜像小节）。
- **列表搜索过滤**：表格上方提供搜索框（hint「搜索仓库路径、描述或可见性」），非空时提供「清除」按钮并显示「显示 N / M 个仓库」计数；大小写不敏感，按仓库路径（`full_name`）、描述与可见性（支持中文「公开/私有」与英文 `public/private`，亦支持单字「公/私」）OR 匹配过滤；无匹配时显示「没有匹配的仓库」；切换平台时清空搜索词。
- **单列排序**：四个列标题（仓库 / 描述 / 可见性 / 最后更新）均可点击且悬停显示手型；点击某列即成为唯一排序列并首次升序（标题追加 `▲`），再次点击同列切换降序（`▼`），点击其他列把唯一排序优先级交给该列；列标题加粗且固定。**「可见性」列宽必须足以容纳排序指示符与文字同行显示**（不得被挤换行）。缺失值规则：描述与最后更新缺失（无值或空白）在升序与降序下均排在末尾；可见性升序公开在前、降序私有在前；最后更新按 ISO 8601 字符串字典序比较；排序稳定。
- **「仓库」列**：
  - **最小宽度与自适应**：按内容自动增长，但视口收窄时**不得低于 220 点**，以免仓库名被压成一列竖排；被压缩的是吸收剩余宽度的「描述」列，该列仍可拖拽调整。
  - **悬停详情卡片（tooltip）**：鼠标悬停在单个仓库名单元格时，以结构化浮层直观呈现仓库详情（严禁多字段混叠为单行）：
    1. 标题行：加粗完整仓库路径（`owner/repo`）及 `[公开]` / `[私有]` 弱化状态标签；
    2. 字段明细：未截断完整描述（支持自动折行）、主页/网站（若有）、网页地址、最后更新时间；
    3. 推送镜像列表：经分隔线区分，展示推送镜像计数与逐条明细（通过 `parse_target` 干净展示 `host/path` 并剥离任何凭据、强制推送标记、同步失败计数）；若无镜像或当前平台不支持推送镜像，展示清晰的弱化状态提示；
    4. 纯展示辅助浮层，**移开鼠标即消失**；在卡片显示期间**右键仓库名时同步消失**（随即弹出
       上下文菜单，卡片不得压在菜单上方）；均不影响原有单元格的单击选中与右键上下文菜单交互。
- **最后更新列单行完整显示**（不折行，溢出裁剪），列宽随内容自动撑开。
- **描述列**：默认截断为 30 个字符（超出以 `...` 结尾），悬停 tooltip 显示完整描述（多行按行渲染）；
  **浏览器最大化时不截断**——完整显示描述（长内容自动折行）。
- **右键仓库名**：菜单「访问 / 编辑 / 迁移 / 删除」：
  - 「访问」浏览器打开仓库页面（来源为平台响应，缺失时由平台站点地址 + owner/repo 推导）；
  - 「迁移」位于「编辑」与「删除」**之间**，点击只打开迁移确认窗（见 §6.12）；
    仓库删除/迁移进行中或列表正在加载时「迁移」与「删除」均置灰；
  - 「删除」位于「迁移」**下方**，点击**只打开二次确认窗**，绝不在此直接发起删除请求；
    仓库删除/迁移进行中或列表正在加载时该项置灰（见 §6.11）；
  - 「编辑」打开**仓库信息编辑弹窗**（标签页方式：「仓库信息」与「仓库镜像」两个标签页；
    **标题（`编辑仓库：<仓库名>`）加粗**；页签维持「仓库信息 / 仓库镜像」两个可切换标签的原样
    （不额外加边框/底色，实测那样反而更难辨认），可点击性由**全局手型光标**提示（见 6.1）；
    **源平台不支持推送镜像时（GitHub/CNB/Codeup）不渲染「仓库镜像」页签**——页签行只剩
    「仓库信息」，也不再显示「该平台暂不支持推送镜像配置」的占位（没有能力的平台不该给入口）；
    若状态里残留镜像页签，打开弹窗时一律落回「仓库信息」；
    页签下方的**字段名（描述 / 主页 / 可见性）加粗**；
    标题行右侧「✕」图标按钮（悬停提示"关闭"）；
    **「访问」按钮常驻标签页行最右侧、位于标题行「✕」的正下方**；本次迁移**只移动「访问」**——
    两个页签选择器（「仓库信息」「仓库镜像」）**保持原位不动**：仍居行左端，
    原顺序、原外观、原交互。目标随**激活页签**——
    「仓库信息」页签打开仓库页面；「仓库镜像」页签打开**源仓库的镜像设置页**
    （平台后缀：AtomGit `/setting/mirror`，Gitea/Forgejo `/settings`，
    GitLab `/-/settings/repository#js-push-remote-settings`）——该页签只存在于支持推送镜像的平台，
    因此没有「不支持时回退开仓库页面」的分支；悬停提示随目标（「打开仓库首页」/「打开镜像设置页」）；
    目标 URL 无法推导时禁用。两个标签页的**内容区内不再有各自的「访问」按钮**
    （「仓库信息」底部按钮行仅剩居中的「保存」）；
    **弹窗宽度固定**——行内输入框/按钮等内容变化不得把窗体撑宽/缩窄：
    弹窗内所有表格的**列宽恒定**（每列占用固定宽度，吸收剩余空间的那一列也仅取剩余宽度、
    内容超宽时裁剪并悬停提示完整值），任何单列都不得因内容变宽而顶开整个窗体）。**「仓库信息」标签的「保存」直接推送元数据到上游平台**
    （description / 主页 / 可见性；主页留空即清空；GitLab 平台不支持主页更新，该字段会被忽略），
    成功后**拉取该仓库最新详情同步到列表行**（身份字段不变，仅更新内容字段），
    并落盘缓存；失败时顶栏报错且列表保持原值。
- 「仓库镜像」标签：推送镜像列表为**表格形式**（表头固定：地址/强制/失败，**不含「创建时间」列**——
  响应中的 `created_at` 仅保留于数据层（反序列化与缓存），UI 不渲染；
  刷新按钮；**镜像列表内不含任何令牌采集入口**——AtomGit 的网页令牌只由用户在平台表单里
  从浏览器 F12 复制填入，应用不再打开授权页面、不监听本地回调、不做授权码换令牌）；
  该列表区在**未加载 / 加载中 / 空态**
  三种状态下必须占据与「表头 + 两行数据」等高的**固定高度区域**（占位文案贴区域顶部、下方补足留白），
  使点击「刷新」前后窗体高度不跳动（空态文案措辞为「暂无推送镜像（点击下方平台的「添加」即可创建）。」）；
  目标平台为**固定表头表格**（列出**全部**已配置平台，只排除源平台自身——推送镜像的能力门禁
  只判**源平台**：源平台不支持时「仓库镜像」页签压根不渲染（连表格占位都不出现）；而 Codeup/GitHub/CNB
  作为镜像目标照常参与，镜像写入由源平台完成。六列：
  **平台**（仅名称）/ **平台类型**（所有行都显示，**加粗**）/
  **目标仓库**（路径输入框，每行都可编辑；初值按目标平台的路径约定生成——**Codeup 为
  `<团队前缀>/<源仓库归属>/<仓库名>` 三段**（平台上仓库的真实路径首段是团队名，只拼两段会得到
  不存在的地址），其余平台为 `<源仓库归属>/<源仓库路径段>`（**目标行跟随源仓库转移**，不再固定用
  目标平台用户名；源归属缺失时才退回目标用户名）——**源仓库路径段优先取仓库 URL 路径
  `path`，缺失时回退显示名 `name`**（AtomGit 的 `name` 与 `path` 可不同，如 `UniDNS` 与 `unidns`；
  用 `name` 建镜像仓库会被平台按该名字创建为域名仓库）；团队前缀留空时 Codeup 也退回两段形式，
  **已有镜像的行优先显示已添加镜像的实际路径**——认领判定只要求镜像 URL 的主机与该平台
  的 git 主机一致（`mirrorOwnedByPlatform`；不要求路径落在用户名/期望目标命名空间下，路径
  完全不同如 `github.com/idevsig/navhive.git` 也认领并回填 `idevsig/navhive`）。从该平台的镜像
  URL 中提取（剥域名、剥 `.git`），而非按规则推导的初值，如已添加
  `https://codeup.aliyun.com/jetsung/jetsung/quota-watch.git`
  则目标仓库显示 `jetsung/jetsung/quota-watch`；初值优先级为：用户编辑草稿 > 已添加镜像实际路径 > 推导初值）；
  不拼出多余斜杠；已有镜像的匹配路径优先回填。该初值同时供「添加」拼镜像地址、「创建」检测与
  建仓、「访问」打开页面与重复镜像判定使用，用户改后一律以输入框当前值为准）/
  **添加·移除**（该平台的镜像操作按钮，**以语义前景色表达动作语义**）/
  **访问**（打开目标仓库页面，平台无站点地址或目标路径为空时禁用）/
  **创建**（建仓按钮）；**表头只标注前三列**，三个动作列不设表头文字（留空占位以对齐）；
  动作列宽度恒足以让按钮文字单行完整显示，且两种文案占用同一宽度（切换时列宽与窗体宽度都不抖动）；
  被裁剪的长内容（平台名、镜像地址）悬停显示完整值。
  **不再使用勾选框与底部的批量「保存」按钮**：镜像增删在行内即时执行——
  「添加·移除」列按源仓库当前镜像列表决定文案与配色（该平台已有镜像 → 「移除」，
  用警示/破坏性的红色系；没有 → 「添加」，用强调色），颜色与点击所执行的操作必须始终一致，
  不允许出现「红色配添加」这类错配；按钮底色保持主题默认，只改文字颜色。
  （曾要求文案再带 `＋`/`－` 符号前缀，用户以「已有配色就不必再加符号」取消。）
  点一下只对**该平台这一条**镜像发起操作：添加即在源仓库创建指向
  `<host>/<目标 owner>/<仓库>.git`（带凭据）的推送镜像，移除即删除该镜像记录；
  完成后刷新镜像列表并落盘缓存，并以「镜像列表已更新」提示收尾（顶替执行中的常驻提示；
  若本次操作失败，随后仍会被红色错误提示覆盖）。
  **操作失败时数据保持不变**：增删失败后重新拉取真实列表推送（列表与「添加·移除」按钮
  状态以平台实际数据为准）；若列表拉取也失败，则不推送列表事件——前端既不清空
  「推送镜像」列表、也不把「移除」变回「添加」，保持操作前的状态，仅弹错误提示；
  执行中标志在该平台的结果事件到达时复位，弹窗不会因此锁死。
  **执行中标志以后端结果事件为准复位**：镜像增删任务结束（无论成败）即复位执行中标志，
  允许紧接着的下一次操作；重复触发不被静默丢弃——返回「已有镜像操作执行中，请稍候」的
  错误提示（静默丢弃会让前端锁定态永远没有事件来解除）。
  镜像列表**尚未加载或正在加载时该按钮禁用**（悬停提示先点「刷新」）——此时无法判断镜像是否已存在，
  盲目创建只会白占每分钟创建额度并被平台拒绝。
  **禁用态仍要一眼可辨**：按钮明显比同状态的可用按钮更暗（不得保留可用态的强调色，否则看起来仍可点击），
  文案与悬停提示保持不变——禁用是「同一个按钮变暗」，不是「换了一个按钮」。
  仓库中**镜像条数已达单仓上限 5 条时「添加」也禁用**（悬停提示「先移除一条再添加」），
  但「移除」仍可用——否则腾不出额度；即便绕过界面，创建请求发出前也会被同样的计数校验拦下。
  **目标平台未填写用户名时点「添加」只提示、不发请求**（与 AtomGit 缺网页令牌的前置拦截同族）：
  镜像地址的登录名来自目标平台的用户名，留空会拼出 `https://:token@host/…` 这类无登录名地址，
  镜像在平台上创建成功但每次推送都鉴权失败，界面上看不出异常；提示点名该平台并指引到「编辑平台」补填。
  按钮不禁用——路径可编辑，凭据是否可用只在派发期判定，避免渲染期与派发期两套结论。
  **「可见性」不常驻列表**（它只在建仓时有意义）：点「创建」后先异步检测目标仓库是否存在——
  已存在 → 仅提示"已存在，无需创建"，不弹窗；不存在 → 打开**「创建目标仓库」确认弹窗**：
  标题加粗，正文按「标签：值」逐行列出 —— 目标平台 / 平台类型 / 仓库路径 `<owner>/<repo>` /
  仓库可见性（同行 公开·私有 选择，默认公开）——**字段名一律加粗**、取值用常规字重，
  底部为居中的「创建」「取消」，
  关闭仅经窗体内按钮；确认后在目标平台按所选可见性建仓，**建仓载荷同时携带源仓库的当前描述**
  （取仓库缓存行的上游描述而非「仓库信息」标签的未保存草稿，与源仓库保持一致）；
  两种情况都**不自动设置推送镜像**。
  **「已存在」的判定按镜像 URL 的主机名（**忽略 `user:token@` 凭据段**）与归属路径比对**：
  凭据段属于鉴权信息、不参与归属比较，否则带凭据的镜像永不等于平台主机名，
  每次点「添加」都会把已有镜像误判为缺失而重复创建（并白占每分钟创建限额）；
  弹窗尚未加载/加载失败时改用仓库缓存中的镜像快照参与同一比对。
  **单次操作执行期间整个编辑弹窗被锁定**（覆盖一层拦截区，吃掉全部点击与滚轮——含标题行
  「✕」、刷新与表格控件——并轻微压暗），直到该请求结束（无论成功或失败）才恢复可点击；
  失败信息照常经提示呈现。锁定层**不放进度转圈**（压暗锁定本身即执行中反馈，转圈不提供额外信息）。
  **目标平台表格为固定高度内部滚动**：「目标平台」标题与表格**表头固定**（sticky），不随行滚动；
  **「添加」「访问」「创建」动作按钮的文字保持一行**（不得被窄列拆成一字一行）；
  「平台类型」列宽收窄到恰好容纳类型名与表头；镜像标签内**没有「打开镜像设置页」按钮**——
  镜像设置页入口由标签行最右侧的「访问」承担（随页签切换目标）。
- 编辑弹窗打开期间，该仓库的详情响应不覆盖正在编辑的草稿。
- 单击仓库名：仅选中仓库（行高亮，便于定位）；**不打开任何编辑面板**——
  编辑功能唯一入口是右键菜单「编辑」打开的仓库编辑弹窗（§6.7）。
- **批量设置镜像弹窗**（页面仓库表勾选 → 工具行「批量设置镜像」按钮打开，见 §6.4）：
  勾选仓库清单（只读）+ 目标平台勾选列表（源平台除外）+ 三种互斥模式——
  1. **仅更新密钥**：只处理已有镜像的项（先删后加，按本次凭据重建），无镜像项跳过且不发请求；
  2. **添加-追加**：已有项按本次凭据更新、缺失项新增——执行后每仓库目标集合为「原集合 ∪ 勾选平台集」；
  3. **添加-清空原有**：先移除该仓库全部既有镜像再逐平台添加（破坏性，**二次确认窗列明各仓库将被移除的镜像清单**）；
  「同时创建目标仓库」仅模式 2/3 提供（可选可见性，默认公开）：需要新增镜像且目标仓库缺失时先建仓（携带源仓库描述），已存在跳过创建。
  弹窗为「勾选仓库 × 勾选平台」展示**目标路径预览**（组织映射已生效）与逐项执行状态（进行中/成功/失败/跳过）与结束汇总；
  执行为**逐仓库逐平台串行**（复用单条命令链路、节流排队与请求总超时），单项失败不中断批次且保持操作前状态；
  执行期间按钮锁定（「批量执行中…」），结束刷新受影响仓库的镜像缓存。
  **组织名映射规则**：在「编辑平台」（§6.5）按平台配置「源组织=目标组织」（每行一条，如 `idev=idevsig`），
  镜像目标路径推导时源归属的组织段（首段）经该平台映射替换（仅首段）——解决同一源组织在不同目标平台不同名的问题。

### 6.5 平台添加/编辑（弹窗）
- 字段顺序：**名称 / 平台类型 / 访问地址 / API 基址 / 用户名 /（Codeup：团队前缀）/ 组织映射 / 令牌 /（AtomGit：网页令牌）**。
- **组织映射**：多行文本编辑（每行 `源组织=目标组织`，如 `idev=idevsig`）；保存时解析为规则列表（非法行忽略），整体覆盖持久化为平台条目字段（旧配置缺省按空映射加载）；批量镜像目标路径推导时源归属的组织段（首段）经该平台映射替换。
- **编辑模式只读三项**：平台类型、访问地址、API 基址不可再编辑（与既有令牌/寻址语义绑定；
  后端保存同样忽略草稿中的这三项并保留既有值）；需变更时删除该平台后重新添加。
- **添加模式地址预设**：切换平台类型时自动清空其它表单字段（名称、用户名、团队前缀、
  组织映射、令牌、网页令牌），访问地址与 API 基址按新类型写入预设：
  - **固定地址（只读、不可编辑）**：GitHub（`https://github.com` / `https://api.github.com`）、
    AtomGit（`https://atomgit.com` / `https://api.atomgit.com/api/v5`）、
    Codeup（`https://codeup.aliyun.com` / `https://openapi-rdc.aliyuncs.com`）；
  - **默认地址（预填、可改为自建实例地址）**：Gitea（`https://gitea.com` / `https://gitea.com/api/v1`）、
    Forgejo（`https://codeberg.org` / `https://codeberg.org/api/v1`）、
    CNB（`https://cnb.cool` / `https://api.cnb.cool`）、
    GitLab（`https://gitlab.com` / `https://gitlab.com/api/v4`）。
  - 打开添加窗体时按初始类型（Gitea）预填默认地址；保存时固定地址类型以预设为准。
- **团队前缀仅 Codeup 显示**：镜像目标路径与自动建仓路径的首段（组织/团队名，如 `jetsung`），
  可留空（留空时路径退回 `<源仓库归属>/<仓库名>` 两段）；配置持久化为可选字段，
  旧配置文件缺该字段时按空串加载。
- 名称全局唯一（编辑时排除自身，重复则窗体内错误提示且不关闭）。
- **编辑保存保持原排序位置**：编辑已有平台并保存后，该平台在左侧列表中的位置**原地不变**
  （不得先移除再追加到末尾）；新增平台才追加到列表末尾。
- 用户名可留空（建仓端点判定与克隆凭据用）；令牌为密码框。
- 保存：成功提示后**关闭窗体**；失败窗体内橙红提示并保持打开，顶栏同步提示。
- 平台删除需确认窗；确认后清理平台与仓库缓存并落库，落库失败返回错误提示。

### 6.7 设置菜单与底部信息栏
- **设置入口**：左侧栏左下角固定一枚**三横（汉堡）图标**按钮——**不再显示「设置」二字**，
  图标以水平线绘制（不依赖字体是否含该字符），悬停提示「设置」；按钮尺寸固定，不随状态变化。
- **浮出菜单（非模态、无遮罩）**：点击图标在其**正上方**浮出纵向列表「添加平台」「全局设置」「退出登录」
  （入口固定于视口左下角，菜单必须**向上弹出**，向下弹出会整体落在视口外而不可见），
  形态与常见软件的左下角菜单一致：
  - **没有半透明 backdrop**，主界面在菜单打开期间仍可正常看到；
  - 再次点击图标即收起（开/合切换）；点击菜单**外部**任意处或按 Esc 也收起；
  - 点击菜单项时**菜单先收起**，随后打开对应窗体（添加平台 / 全局设置）或调用登出
    （`POST /api/auth/logout` 清除服务端会话并跳转 `/login`，无二次确认），不保留菜单；
  - 菜单不再有独立的「关闭」条目（收起经上述任一方式完成）；
  - 菜单的开合状态是**唯一来源**（由 UI 框架的弹出层自身记忆持有），应用侧不再另设布尔字段。
- **底部信息栏**：主内容区底部（仓库表下方）居中展示一行信息（参考 unidns）：
  `© 2026 MirGit · GitHub · AtomGit · Documents`，三个链接依次指向项目 GitHub 仓库、
  AtomGit 仓库与文档站 `https://mirgit.gcli.cn`（新窗口打开，`noopener noreferrer`）；
  上边框分隔线、弱化色、12px 加粗；链接默认无下划线，悬停时显示下划线并转主题色。
  不再有独立的「关于」弹窗。
- **全局设置弹窗**：使用 `Modal`，标题「全局设置」，唯一字段为**单次 HTTP 请求超时秒数**
  （输入框 + 范围说明）；合法范围 **1–600 秒**（前端与后端双重校验，非法值窗体内提示且保持打开），
  **默认 30 秒**（旧配置文件缺省该字段时回退 30，向后兼容）。该超时是**请求总超时**
  （从发起连接到响应体读取完成的全程计时，`RequestBuilder::timeout` 实现——
  不能只用 `ClientBuilder::timeout`：那只是空闲超时，服务端持续慢速吐数据时永不触发），
  **所有平台 API 请求共用**（列表/详情/更新/删除/镜像等）；保存后**立即生效**
  （之后构建的所有请求客户端都使用新值）并**落盘持久化**，下次启动保持。
  保存成功提示「全局设置已保存：请求超时 N 秒」并关闭窗体。
- **访问令牌区块**（同一弹窗内，位于请求超时设置下方，独立于 MCP 服务区块）：
  - 展示启用状态（已启用 / 未启用）、来源（`设置页生成的令牌` / `未配置`）与脱敏令牌
    （`****` + 末 4 位）；
  - 操作按钮：生成令牌（来源为 `settings` 时文案为「重置令牌」）与停用令牌；生成后
    **一次性**展示明文令牌与复制按钮（`navigator.clipboard.writeText`，失败提示
    「复制失败，请手动复制」并选中输入框），再次打开或刷新状态后仅显示脱敏值；
  - 同一令牌可用于 `/mcp`、受保护的 REST API 与项目 SKILL（`Authorization: Bearer <token>`）；
    停用后 `/mcp` 与 Bearer API 鉴权均恢复拒绝（401）；操作进行中按钮防重入。
- **MCP 服务区块**（同一弹窗内，位于访问令牌区块下方）：
  - 展示端点地址 `<当前站点 origin>/mcp`（只读文本），并说明请求头携带
    `Authorization: Bearer <令牌>`。
- **与全局提示层的层级关系**：浮出菜单位于普通前景层，全局 toast 的拦截层仍在其上——
  toast 显示期间菜单不可点击（与所有前景窗体一致，不为菜单开例外）。

### 6.9 弹出窗体通用
- 所有弹出窗体使用**模态对话框容器**：**每次打开相对主窗体居中**（锚点固定，
  不继承上次位置、不可拖动），自带**半透明黑色 backdrop（alpha 110）拦截底层一切点击**。
- 自绘标题行（heading）；内容区随窗体自适应。
- 背景点击与 Esc **不**关闭窗体（避免误触丢失输入）；关闭仅经窗体内按钮，
  窗体全部关闭后 backdrop 消失。
- **唯一例外**：左下角设置菜单是**浮出列表而非弹窗**——无 backdrop、不居中、贴着入口按钮展开，
  点外/Esc/再点图标即收起（见 §6.7）；它打开的全局设置窗体仍遵循上述模态规则。

### 6.10 提示与 toast
- 瞬时消息显示于顶部栏（配置保存成功/失败、拉取结果、浏览器打开失败等）。
- 表单校验失败同时显示于窗体内部（醒目颜色）。
- **toast 浮动提示**：操作反馈（创建/保存/镜像等）以浮动 toast 呈现——主窗体相对居中，
  成功绿 / 失败红；**自动消失时长只有一个值（4 秒），错误提示与普通提示相同**——错误不再单独延长
  （曾给错误延长到 12 秒，因为下面的全屏拦截层会把冻结时间一并拉长到 12 秒，已取消）；
  「执行中」类提示持续显示直到被下一条结果顶替（如顶栏「刷新」触发的
  「正在刷新仓库列表…」：该长驻 toast 的全屏拦截层在拉取期间**冻结底层全部交互**，
  拉取成功/失败的结果 toast 到达时顶替之并解除冻结；期间顶栏「刷新」按钮保持禁用，防重复触发）。
  toast **带完整四边框**（描边 + 圆角 + 内边距），宽度**同时有下限与上限**（均随视口缩放）：
  下限使一句短提示不再被窄容器拆成两三行、长短消息视觉宽度一致；上限使**超长的失败信息
  在框内折行**，而不是撑成一整行冲出屏幕（否则右边框与后续文字都看不见）。
- **toast 可手动关闭（仅成功 / 失败两种形态）**：这两种形态在浮层右上角悬挂圆形「✕」
  关闭钮——半悬出框外（气泡角标式）、深色底白叉、悬停提示「关闭」且悬停/按下有提亮反馈；
  点击立即清除提示，底层交互随之恢复。**手动关闭只提前结束本次提示**，
  其余行为不变——4 秒自动消失照旧。点击消息文本区域本身不产生任何动作，
  也不会穿透到被冻结的底层。
- **「执行中」（长驻）形态不可手动关闭**：不渲染「✕」关闭钮，只能由结果提示顶替或
  任务自然结束消失——防止任务执行期间被误点/恶意中断；拦截层冻结语义不变
  （与 toast 同源同寿）。
- **toast 显示期间底层窗体一律不可交互**（固定约束）：只要 toast 还在屏上，全屏拦截层就
  一直生效，**覆盖点击、拖拽与滚轮，并吃掉 hover**（底层控件不得被激活/高亮），
  覆盖范围包含所有弹出窗体（编辑弹窗、确认窗等），层级必须高于弹窗；
  **提示消失后交互才恢复**：拦截层与 toast 同源同寿，停留多久就冻结多久。

### 6.11 仓库删除（远端，不可逆）

- **删除对象是远端仓库**：只通过平台 REST API 发出删除请求；本应用是纯 API 管理器，
  不存在「删除本地副本」的语义，也不得执行任何本地命令。
- **入口**：仓库表右键菜单「删除」（位于「编辑」下方）。
  **不按平台做能力门禁**：所有平台一律照常发起删除，失败呈现平台原文。
- **平台专有的前置说明行**：确认窗在通用文案下**再补一行**，仅对「删除受平台开关/回收站影响」的平台渲染——
  GitLab：删除后进入回收站、管理员可恢复；
  CNB：若删除被拒，多为组织未开启「危险操作 → 允许通过 Open API 删除组织下资源」，
  该行后附**可点击的跳转按钮**，用系统浏览器打开该组织的
  `…/<组织>/-/settings/groupControl`（地址无法推导时整块不渲染，绝不打开错页）。
  跳转沿用本项目唯一允许的子进程调用（浏览器打开），失败原因写进瞬时消息。
- **二次确认窗**（`Modal`，与其他弹窗同规则：背景点击与 Esc 不关闭）：
  - 标题「删除仓库」加粗；正文按「字段名：值」逐行、字段名加粗；
    明确提示销毁范围（仓库及其提交历史无法由本应用恢复），
    平台有回收站/可恢复期时一并说明（如 GitLab 删除后进入回收站）；
  - 按钮水平居中：**「确认删除」（危险色前景，与镜像「移除」同一配色语义）+「取消」**；
  - 确认后才发起删除请求，取消则关窗且零请求。
- **执行与互斥**：删除经限流退避包装后异步发出；进行中显示「正在删除仓库 …」的长驻提示，
  期间**禁用顶栏「刷新」与仓库右键「删除」**（同一时刻只允许一条删除，且防止晚到的列表
  整表覆盖把已删行拉回）；无论成功或失败，该互斥标志都必须复位，不得永久锁定。
- **成功后的收尾**：从内存列表移除该行并**落盘缓存与配置**（指向该仓库的编辑器/编辑弹窗
  草稿/镜像列表与匹配一并清理）；缓存写入失败时**回滚内存列表**并提示，不留半删状态。
- **失败呈现**：平台返回的原文原因必须透传（含响应体里的 `message`/`detail`/`error` 等字段）；
  权限不足（**401 与 403 都算**，CNB 的 scope 不足回 401）时在原文后追加一句该操作所需的权限/scope，
  且原文与提示必须拼成**同一条消息**（否则界面只显示其中一句）；错误文案不得含裸令牌。

### 6.12 仓库迁移（远端）

- **入口**：仓库表右键菜单「迁移」（位于「编辑」与「删除」之间）；删除或迁移进行中、或仓库列表加载中时置灰。
- **确认弹窗**（`Modal`，背景点击与 Esc 不关闭）：标题「迁移仓库」加粗；正文逐行展示当前平台（名称与类型）
  与仓库 `full_name`，字段名加粗；目标输入框「目标用户/组织：」带当前仓库列表 owner 去重后的
  `<datalist>` 候选，同时允许自由输入任意单段或多段路径（如 `acme`、`group/sub`）；
  平台差异弱化说明：GitHub 个人目标需对方接受、GitLab 需 `api` scope 及目标命名空间权限、
  CNB 需 `repo-manage:rw` 与 `repo-code:rw`、Codeup 目标代码组需已存在，其余平台说明目标用户/组织需存在且有权限；
  行内错误区：目标为空、含空白/空路径段/首尾 `/`、或与当前 owner 相同（忽略大小写）时显示错误、
  不发请求、不关窗；确认后关闭弹窗再发起请求。
- **执行与互斥**：迁移经限流退避包装后异步发出；进行中显示「正在迁移仓库 … 至 …」的长驻提示，
  期间**禁用顶栏「刷新」与仓库右键「迁移」「删除」**；迁移与删除共享互斥（同一时刻只允许一项），
  无论成功或失败均复位互斥标志，失败时透传平台原文与 401/403 权限提示（不含裸令牌）。
- **成功后的收尾**：不重拉列表——后端按旧 `owner`/`name` 就地更新缓存行
  （`owner = 新归属`、`full_name = <新归属>/<name>`、`web_url` 清空，仓库名与其余字段不变）并落盘；
  成功后推送 `repo-transferred` 事件（`platform_id`、旧 `owner`/`name`、`new_owner`、`new_full_name`）
  与成功提示；前端仅在事件属于当前选中平台时原地更新匹配行与选中项（`web_url = null`），不整表刷新。
  若远端迁移成功但本地缓存写库失败，回滚内存列表并明确提示「已迁移，但本地列表写入失败」。

### 6.13 应用图标与站点品牌

- **单一图标资产源**：品牌图标资产为 `assets/icons/mirgit.svg`；浏览器标签页 favicon 与部署实例品牌资产均由该资产派生，确保同源 artwork。图标采用深色圆角矩形底与青紫渐变对称双弧，在浅色与深色主题下均有良好对比。
- **favicon 输出**：`GET /favicon.ico` 返回内嵌品牌图标（优先 `favicon.ico`/`favicon.png`，兜底 `mirgit.svg` 以 `image/svg+xml` 输出），浏览器标签页显示该 artwork；前端入口以 `/favicon.svg` 链接同一资产。
- **PWA 安装（manifest）**：`frontend/public/` 提供 `manifest.webmanifest`（`name`/`short_name` 为 `MirGit`、`start_url`/`scope` 为 `/`、`display: standalone`、`theme_color` `#2f6fed`、`background_color` `#ffffff`）与由品牌 SVG 派生的 `icon-192.png`/`icon-512.png`；全部页面 `<head>` 声明 `<link rel="manifest" href="/manifest.webmanifest">`，浏览器地址栏提供安装入口。服务端静态资源 MIME 映射须返回 `application/manifest+json; charset=utf-8`。
- **Service Worker**：`/sw.js` 仅在**生产构建**注册（`frontend/src/lib/pwa.ts`，dev 模式不注册以免干扰热更新），只缓存同源静态资源：页面导航网络优先（离线回退缓存），其它静态资源缓存优先（Astro 产物带内容指纹）；`/api/` 与跨域请求不拦截、不缓存；缓存版本 `mirgit-static-v1`，激活时清理旧版本。

## 7. 异步与响应性

- 所有平台 API 网络操作运行于服务端异步任务（tokio），进度经 SSE 事件回推前端；
  前端请求/响应不阻塞界面。
- 事件：仓库列表加载完成、详情加载完成、应用完成、目标校验完成、错误。
- 事件到达后前端更新对应平台的状态与缓存。
- 同一平台并发刷新以最后请求为准（结果按平台 id 匹配后落位）。
- **速率限制自动重试**：平台普遍按每分钟请求数限流，返回 429（或错误文本含
  `rate limit` / `too many requests` / `429` / 「频繁」等关键字）时**自动退避重试**——
  首次等 3 秒、其后指数增长并封顶单次 20 秒，累计等待不超过 **2 分钟**窗口
  （剩余时间不足以完成下一次等待则放弃并上报错误）；每次等待期间向 UI 反馈
  「命中平台速率限制，N 秒后重试…」。非限流错误（401/403/404/网络失败）**不重试**，直接上报。
- **MCP 工具调用同步等待**：MCP 无状态请求在 HTTP 请求内 `.await` 业务执行函数（不另起后台任务），
  长操作（刷新仓库列表、AtomGit 镜像写入排队）耗时受全局请求超时与限流退避窗口约束，客户端
  需配置足够超时；执行期间照常向 Web 端推送 SSE 事件，两端缓存保持一致。

## 8. 安全与凭据

- 令牌在 UI 与日志中**一律脱敏**（仅末 4 位可见，`****1234` 形式；不足 4 位全掩码）。
- 带凭据的克隆 URL（`https://username:token@host/owner/repo.git`）可由
  平台条目组装导出，但**禁止写入日志或常驻 UI**。
- 平台数据结构不得在 Debug 输出中泄露裸令牌。
- **打开外部链接的唯一实现**是前端 `api.openInBrowser(url)`（内部 `window.open(url, "_blank", "noopener")`）；
  服务端 `/api/open-in-browser` 只校验并回传目标 URL，**零子进程**；UI 里所有
  「访问 / 前往设置页」类跳转都必须经它，**不得改用富文本超链接等由界面框架自行唤起浏览器的通道**
  （约束的抓手是前端跳转函数，不是文案）。
- 配置文件落盘使用私有权限（0600）；使用 SQLite 时数据库文件位于数据目录，同样应限制访问权限。
- **忘记口令的运维通道**：`reset-password` 子命令连接配置指向的数据库，交互式输入新口令
  （符合口令策略）后覆盖口令哈希，**不校验旧口令**；执行前应停止服务以避免写冲突，
  完成后重启服务即可用新口令登录。该操作不影响平台条目与令牌。
- **访问令牌**：独立于管理员口令与平台令牌的 Bearer 令牌（格式 `mgt_` + 64 位十六进制），
  只保存在数据库 `settings.mcp_token`（由设置页生成，不提供环境变量/配置文件配置）；
  未配置时 `/mcp` 恒返回 401（默认关闭）。同一令牌也可经 `Authorization: Bearer` 访问
  受保护的 REST API（与 `/mcp` 共用）。明文仅由 `POST /api/token` 响应返回一次，
  `GET /api/token`、日志、错误文案与事件载荷一律只出现脱敏值（`****` + 末 4 位）；
  比较采用常量时间实现；认证失败不区分「缺失」「格式错」「不匹配」。
  `/mcp` 在认证前校验 `Origin`（有 `Origin` 且其 `host[:port]` 与请求 `Host` 不一致，或
  `Origin: null` / 非 http(s) / 带路径 → 403；无 `Origin` 的非浏览器客户端放行），防 DNS rebinding。
  公网部署应经 TLS 反向代理，避免令牌明文传输。

## 9. 错误处理

- 任何错误不崩溃应用：以瞬时消息/窗体内提示呈现。
- 网络失败、令牌无效（401）、解析失败等均带上下文（端点/页码/原因）。
- 配置或缓存落盘失败时**回滚内存状态**，保持数据一致。
- **Gitea/Forgejo 的镜像写操作（创建/删除）失败时，错误文案必须带上平台响应体里的原因**，
  不得只显示状态码——平台侧的策略性拒绝（管理员禁用新建推送镜像、站点地址白名单不通过、
  令牌权限不足）只有靠原文才能诊断。取值次序：JSON 的 `message` 与 `errors[]`（逐条以「；」拼接）
  → 非 JSON 的纯文本原文 → 都没有（空体或 HTML 错误页）则退回状态码文案（保留 403/404/429 提示）。
  原文超过 200 字符截断省略；**响应体可能回显凭据，进入文案前必须把已知令牌替换为脱敏形式**。
  其他平台维持仅状态码的文案。
- **MCP 错误分层**：协议层错误（解析失败、非法请求、未知方法、非法参数/未知工具/未知资源）
  以 JSON-RPC error 返回；工具业务与参数错误以 `tools/call` 结果 `isError: true` + 中文
  「错误：…」返回，平台原文照常透传，文案不含裸令牌。

## 10. MCP 服务

MirGit 在现有 axum 进程内提供 MCP（Model Context Protocol）服务，供 AI 客户端以工具与资源方式
访问同一套仓库管理能力。协议实现为手写 2025-era 无状态子集（不引入官方 SDK），不新增依赖与数据库迁移。

### 10.1 端点与传输

- 端点：**根路径 `POST /mcp`**（不在 `/api` 下）；`GET /mcp` 与 `DELETE /mcp` 返回
  `405 Method Not Allowed` + `Allow: POST`（不提供独立 SSE 流与会话删除）。
- 无状态 Streamable HTTP：每次 `POST` 携带**单条** JSON-RPC 2.0 消息（不支持批量数组），
  成功与错误响应均为 `application/json`；**不分配 `Mcp-Session-Id`**（重启不丢会话，无跨请求状态）。
- 通知：无 `id` 的通知（如 `notifications/initialized`）返回 HTTP `202` 空体。
- 解析失败（非法 JSON）返回 HTTP `400` + JSON-RPC `-32700`（`id: null`）；JSON-RPC 层错误
  （`-32600`/`-32601`/`-32602`）返回 HTTP `200` 的 JSON-RPC error 响应。

### 10.2 协议方法

| 方法 | 说明 |
| --- | --- |
| `initialize` | 协议版本协商：支持 `2025-11-25` > `2025-06-18` > `2025-03-26`；请求版本在支持列表内原样回显，否则回服务端最高版本；返回 `capabilities: {tools: {}, resources: {}}`、`serverInfo: {name: "mirgit", version: <CARGO_PKG_VERSION>}` 与 `instructions` 用法简述 |
| `notifications/initialized` | 通知（无 `id`），返回 202 |
| `ping` | 返回 `result: {}` |
| `tools/list` | 返回 15 个工具定义（`name`、`description`、`inputSchema`、`annotations`） |
| `tools/call` | 调用工具：`{name, arguments?}`；未知工具名 → `-32602` |
| `resources/list` | 返回 2 个静态资源 |
| `resources/templates/list` | 返回 3 个资源模板 |
| `resources/read` | 读取资源：`{uri}` → `{contents: [{uri, mimeType, text}]}`；未知 URI/平台/仓库不在缓存 → `-32602` 且 `error.data.uri` 回传 URI |

- 未知方法 → `-32601`；非法请求（非对象、`jsonrpc != "2.0"`、`method` 缺失、`params` 类型错、
  `id` 类型非法）→ `-32600`；参数校验失败 → `-32602`。
- **工具结果格式**：成功为 `{content: [{type: "text", text: <格式化 JSON>}], structuredContent?: <对象或数组>}`
  （对象/数组结果同时给 `structuredContent`，兼容新旧客户端）；工具业务/参数错误为
  `{content: [{type: "text", text: "错误：<中文原因>"}], isError: true}`（不当作 JSON-RPC 错误）。
- **平台显式化**：工具参数 `platform_id` 缺省时取当前选中平台；显式传入时**不改变**
  Web 端的 `selected_platform_id`，并跳过「选中平台已切换则丢弃」检查。
- 所有工具共享 Web 端业务执行路径：`rate_limited!` 限流退避、互斥标志（`mirror_applying` /
  `repo_deleting` / `repo_transferring`）、缓存写库与 Redis 同步、SSE 事件与脱敏规则一致；
  并发冲突返回清晰中文错误（如「已有镜像操作执行中，请稍候」「仓库删除进行中」
  「仓库迁移进行中」）。

### 10.3 认证与 Origin 校验

- 令牌只来自数据库 `settings.mcp_token`（设置页生成，不提供环境变量或配置文件配置）；
  未配置时 MCP 视为关闭，`/mcp` 恒返回 401。
- 同一令牌也可经 `Authorization: Bearer <token>` 访问受保护的 REST API（`require_auth`
  同时接受会话 Cookie 或 Bearer 令牌）；未配置或停用后 Bearer API 鉴权被拒。
- 请求头 `Authorization: Bearer <token>`（scheme 大小写不敏感）；缺失、格式错、不匹配或未配置
  统一返回 `401` + `WWW-Authenticate: Bearer` + 简短 JSON 错误体，不区分具体原因。
- 令牌比较使用**常量时间**实现；令牌格式 `mgt_` + 64 位十六进制（约 244 位随机）。
- **Origin 校验在认证之前**：请求携带 `Origin` 时解析其 `host[:port]` 与请求 `Host` 头比较，
  不一致返回 `403`；`Origin: null`、非 `http(s)` scheme 或带路径的 `Origin` 一律 `403`；
  不校验 scheme（反代 HTTP/HTTPS 均可用）；**无 `Origin` 头（非浏览器客户端）放行**。
  目的为防 DNS rebinding 跨站访问。
- 令牌管理接口（会话 Cookie 或 Bearer 令牌认证）：`GET /api/token`（状态/来源/脱敏令牌，
  `source` 取值 `settings` / `none`）、`POST /api/token`（生成并写数据库，**明文仅本次响应
  返回一次**）、`DELETE /api/token`（清除数据库令牌，`/mcp` 与 Bearer API 鉴权均失效）。

### 10.4 工具清单

| 工具 | 参数 | 注解（readOnly / idempotent / destructive） | 说明 |
| --- | --- | --- | --- |
| `list_platforms` | 无 | 只读 / 幂等 / 非破坏 | 返回 `{platforms: PlatformView[], selected_platform_id}`（令牌脱敏） |
| `list_repos` | `platform_id?`、`refresh?: bool=false` | 只读 / 幂等 / 非破坏 | 默认读本地缓存（零网络）；`refresh=true` 实时刷新并落库，返回 `{platform_id, platform_name, repos}` |
| `get_repo_details` | `platform_id?`、`owner`、`name` | 只读 / 幂等 / 非破坏 | 实时拉取仓库详情（`RepoDetails`） |
| `get_settings` | 无 | 只读 / 幂等 / 非破坏 | 返回 `{request_timeout_secs}` |
| `update_repo` | `platform_id?`、`owner`、`name`、`description?`、`website?`、`private: bool` | 写 / 幂等 / 非破坏 | 更新元数据并返回最新详情；`description`/`website` 缺失、`null` 或空白串均视为清空 |
| `create_repo` | `platform_id`、`path`、`private?: bool=false`、`description?: string=""` | 写 / 非幂等 / 非破坏 | 在目标平台建仓（含 Codeup 路径规范化），不自动设置镜像；返回 `{platform_id, platform_name, path, owner, repo_name}` |
| `delete_repo` | `platform_id?`、`owner`、`name`、`confirm: bool` | 写 / 非幂等 / **破坏** | **不可逆**；`confirm` 非 `true` 时返回 `isError`（提示需 `confirm=true`）且零请求；与刷新/迁移/删除互斥 |
| `transfer_repo` | `platform_id?`、`owner`、`name`、`new_owner`、`confirm: bool` | 写 / 非幂等 / **破坏** | 迁移仓库归属（支持多段目标路径）；`confirm` 非 `true` 时返回 `isError`（提示需 `confirm=true`）且零请求；非法目标（空/含空白/与当前归属相同）校验失败零请求；与删除/迁移互斥；返回 `{transferred, platform_id, platform_name, owner, name, new_owner, new_full_name}` |
| `list_mirrors` | `platform_id?`、`owner`、`repo_path` | 只读 / 幂等 / 非破坏 | 源平台不支持推送镜像时返回 `isError`；返回 `{platform_id, platform_name, owner, repo_path, mirrors}`，镜像 URL 脱敏 |
| `add_mirror` | `platform_id?`、`owner`、`repo_path`、`target_platform_id`、`target_path` | 写 / 非幂等 / 非破坏 | 复用全部前置校验（目标平台存在、用户名、AtomGit 网页令牌、单仓 5 条上限、互斥）；返回 `{message, mirrors}`（脱敏） |
| `remove_mirror` | `platform_id?`、`owner`、`repo_path`、`mirror_ref` | 写 / 非幂等 / **破坏** | 返回 `{message, mirrors}`（脱敏） |
| `update_settings` | `request_timeout_secs: integer` | 写 / 幂等 / 非破坏 | 1–600 校验；立即生效并落库；返回 `{request_timeout_secs}` |
| `update_platform` | `id`, `name?`, `web_url?`, `username?`, `team_prefix?`, `token?`, `web_token?`, `org_map?` | 写 / 幂等 / 非破坏 | 部分更新平台信息；`id` 必填，省略字段沿用原值，空令牌串沿用原值，`org_map` 传数组则整体覆盖；与 Web 端共用 `tasks::execute_save_platform`；返回脱敏 `PlatformView`（不含明文令牌，网页令牌仅以 `has_web_token` 表示存在性） |
| `create_platform` | `name`、`platform_type`、`token`、`base_url?`、`web_url?`、`username?`、`team_prefix?`、`web_token?`、`org_map?` | 写 / 非幂等 / 非破坏 | 新增平台条目；`platform_type` 为小写枚举（`gitea`/`forgejo`/`gitlab`/`github`/`atomgit`/`cnb`/`codeup`）；`base_url`/`web_url` 省略时用官方预设；与 Web 端共用 `tasks::execute_save_platform`；返回脱敏 `PlatformView` |
| `delete_platform` | `id`、`confirm: bool` | 写 / 非幂等 / **破坏** | **不可逆**；`confirm` 非 `true` 时返回 `isError`（提示需 `confirm=true`）且零副作用；删除平台并清理仓库缓存；与 Web 端共用 `tasks::execute_delete_platform`；返回 `{deleted: true, id}` |

- 工具名 `snake_case`、动词开头；`inputSchema` 为手写 JSON Schema（`type: "object"`、
  `properties`、`required`、字段 `description`）；`annotations` 三项
  （`readOnlyHint`/`idempotentHint`/`destructiveHint`）与实现一致。
- 参数缺失、类型错、空串必填项等 → `isError: true` 中文原因；未知工具名 → `-32602`。
- `create_repo` 为单步明确操作，不做 Web 端「检测→确认→创建」两步流程，也不去重；已存在时透传平台错误。
- 平台条目增删改查均已提供（`list_platforms`、`create_platform`、`update_platform`、`delete_platform`），结果中的令牌一律脱敏。

### 10.5 资源（只读本地缓存）

- **静态资源**（`resources/list`）：
  - `mirgit://platforms`：`{platforms, selected_platform_id}`（平台令牌脱敏）；
  - `mirgit://settings`：`{request_timeout_secs}`。
- **资源模板**（`resources/templates/list`）：
  - `mirgit://repos/{platform_id}`：该平台缓存仓库摘要数组；
  - `mirgit://repo/{platform_id}/{owner}/{name}`：缓存中匹配的仓库行（`owner` 精确匹配且
    缓存行 `r.path == name || r.name == name`，兼容 AtomGit 路径段与显示名差异）；
  - `mirgit://mirrors/{platform_id}/{owner}/{repo}`：缓存仓库行的 `push_mirrors`（脱敏）；
    不支持推送镜像的平台直接返回空数组（不要求仓库在缓存中）。
- `owner` 允许包含 `/` 多段路径（如 GitLab 子群组）：URI 按首段 `platform_id`、末段仓库名、
  中间段拼回 `owner` 解析（至少 3 段）。
- 资源只读本地配置与仓库缓存，**不发起任何平台网络请求**；内容类型 `application/json`，
  文本为格式化 JSON，凭据段与令牌一律脱敏。
- 未知 URI、平台不存在或仓库不在缓存 → JSON-RPC `-32602`（`error.data.uri` 带请求 URI）。
- `resources/read` 返回 `{contents: [{uri, mimeType: "application/json", text: <JSON>}]}`。

### 10.6 安全与部署约束

- MCP 令牌脱敏、日志与错误文案不得出现明文令牌；生成响应仅返回一次明文（详见 §8）。
- 公网部署应经 TLS 反向代理暴露 `/mcp`；同机/内网访问可直连。
- 默认关闭（未配置令牌时拒绝一切 `/mcp` 请求）；启用后在全局设置弹窗生成令牌（令牌也可
  用于受保护的 REST API 的 Bearer 认证）。
