# 上游平台 API 汇总

MirGit 通过各平台的 REST API 完成仓库列表、元数据更新、存在性检测、建仓、 删除与推送镜像管理。本页汇总各平台**实际使用到的接口**、鉴权方式与字段约定； 完整上游规范以各平台官方文档/OpenAPI 为准（链接见总览表）。新增或调整平台 接口后，请同步更新对应章节的「使用的接口」与注意事项。

## 1\. 平台总览

| 平台（类型值） | API 根（预设） | 鉴权 | 推送镜像载体 | 上游规范 |
| --- | --- | --- | --- | --- |
| Gitea（`gitea`） | 自建/`https://gitea.com/api/v1` | `Authorization: token <t>` | ✅ | [Swagger](<https://gitea.com/api/swagger>) · [OpenAPI](<https://gitea.com/openapi3.v1.json>) |
| Forgejo（`forgejo`） | 自建/`https://codeberg.org/api/v1` | `Authorization: token <t>` | ✅ | [Swagger](<https://v17.next.forgejo.org/api/swagger>) · [OpenAPI](<https://v17.next.forgejo.org/swagger.v1.json>) |
| GitLab（`gitlab`） | 自建/`https://gitlab.com/api/v4` | `PRIVATE-TOKEN: <t>` | ✅ | [REST API](<https://docs.gitlab.com/api/rest/>) · [OpenAPI](<https://gitlab.com/gitlab-org/api-docs/-/raw/main/public/openapi_v3.json>) |
| GitHub（`github`） | `https://api.github.com`（GHE `{base}/api/v3`） | `Authorization: token <t>` + `Accept: application/vnd.github.v3+json` | ❌ | [REST API](<https://docs.github.com/en/rest/quickstart>) |
| AtomGit（`atomgit`） | `https://api.atomgit.com/api/v5` | `Authorization: Bearer <t>`（镜像写操作另需网页令牌） | ✅ | [API 文档](<https://atomgit-api-doc.atomgit.com/>) |
| CNB（`cnb`） | `https://api.cnb.cool` | `Authorization: <t>`（无前缀）+ `Accept: application/vnd.cnb.api+json` | ❌ | [API 文档](<https://api.cnb.cool/>) · [Swagger JSON](<https://api.cnb.cool/swagger.json>) |
| Codeup（`codeup`） | `https://openapi-rdc.aliyuncs.com` | `x-yunxiao-token: <t>` + `Referer`/`Origin: https://codeup.aliyun.com` | ❌ | [云效 OpenAPI](<https://help.aliyun.com/zh/yunxiao/developer-reference/api-devops-2021-06-25-overview>) |

> MirGit 仓库不再保存上游 OpenAPI 快照文件，以本页索引与官方链接为准。

## 2\. 通用约定

### 2.1 归属与路径解析

- **归属一律从完整归属路径去末段推导**（`providers::owner_from_full_name`）： Gitea/Forgejo/GitHub 用 `full_name`、GitLab 用 `path_with_namespace`、CNB 用 `path`、AtomGit 用 `namespace.path`（缺失时按 `full_name` 去末段）；响应中的 `owner` 字段仅作兜底——AtomGit / CNB 的 `owner` 可能是创建者，仓库转移后不更新。
- **AtomGit `path` vs `name`**：`name` 是显示名，`path` 才是 API 寻址段 （如 `FlowAnvil` ↔ `.github`）；详情/更新/删除/镜像相关端点一律用 `path`， 缺失回退 `name`。
- **Codeup 显示路径**：`pathWithNamespace` 剥离首段组织名仅用于展示层，数据层 保留完整归属路径供详情/更新/删除 API 使用；支持 `<组织>/<群组>` 多段归属。
- **路径编码**：多段 owner 逐段百分号编码后以 `/` 拼回（`providers::encode_repo_path`）； GitLab 整条路径的 `/` 也编码为 `%2F`。

### 2.2 权限过滤

列表接口只保留管理权限仓库：Gitea / Forgejo / GitHub 为 `permissions.admin`， AtomGit 为单数 `permission.admin`，GitLab 通过服务端 `min_access_level=40` （Maintainer+）过滤；权限字段缺失时保守保留。

### 2.3 错误归一化与限流退避

- `status_err_with_body` 把平台响应体中的可读原因附在错误消息后：依次提取 JSON 的 `message` / `detail` / `error` / `error_message` 与 `errors[]`（以「；」拼接）， 非 JSON 退回原文；超过 200 字符截断；已知令牌先脱敏。无有效原因时退回状态码 文案（保留 403/404/429 提示）。
- 权限不足（**401 与 403 都算**，CNB scope 不足回 401）时 `scope_hint` 在原文后 追加该操作所需权限/scope，拼成同一条消息。
- 所有 provider 调用经 `retry_on_rate_limit`：命中 429 或限流文案 （`rate limit` / `too many requests` / `429` / 「频繁」等）时按 3s→20s 指数退避， 累计等待不超过 120s 窗口；每次等待发 `progress` 事件提示。非限流错误直接上抛。

### 2.4 推送镜像统一模型

`PushMirrorInfo`（`models.rs`）：`id`、`url`、`force`、`is_private`、 `number_of_failures`、`created_at`、`last_update_at`、`remote_name`（Gitea/Forgejo）。 镜像 URL 统一形如 `https://<username>:<token>@<git_host>/<path>.git`，事件与界面 展示前经 `sanitize_mirror_url` 剥除 `user:token@` 段；`parse_target` 比对主机名 与路径（忽略凭据段、去 `.git`）。

## 3\. Gitea

- API 根：`{base_url}/api/v1`（base\_url 可为站点根或带 `/api/v1`，自动归一化）
- 鉴权：`Authorization: token <token>`

### 使用的接口

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/api/v1/user/repos?page=&limit=` | 仓库列表（分页到空页，仅保留 `permissions.admin`） |
| GET | `/api/v1/repos/{owner}/{repo}` | 仓库详情 / 存在性（404 = 不存在） |
| PATCH | `/api/v1/repos/{owner}/{repo}` | 更新元数据 `{description, website, private}` |
| POST | `/api/v1/user/repos` 或 `/api/v1/orgs/{owner}/repos` | 建仓 `{name, private, auto_init}`（携带源仓库描述） |
| DELETE | `/api/v1/repos/{owner}/{repo}` | 删除仓库（204 即成功） |
| POST | `/api/v1/repos/{owner}/{repo}/transfer` | 迁移仓库 `{new_owner}`（2xx 含 202 即成功；需仓库管理员权限；**待实测**） |
| GET | `/api/v1/user` | 当前用户登录名（建仓端点判定） |
| GET | `/api/v1/repos/{owner}/{repo}/push_mirrors` | 镜像列表（`remote_address`→`url`、`sync_on_commit`→`force`、`last_error` 非空→失败 1 次） |
| POST | `/api/v1/repos/{owner}/{repo}/push_mirrors` | 创建镜像 `{remote_address, remote_username, remote_password, interval, sync_on_commit}` |
| DELETE | `/api/v1/repos/{owner}/{repo}/push_mirrors/{remote_name}` | 删除镜像（`remote_name` 取列表响应） |

### 行为说明

- **创建镜像必带 `interval = "0"` 且 `sync_on_commit = true`**：`interval` 缺省即 400（服务端 `time.ParseDuration` 失败），`"0"` 不进周期队列、不同步下限校验； 同步完全由提交触发，两者皆假会得到永不推送的镜像。`remote_address` 不得含 凭据，凭据拆进 `remote_username` / `remote_password`。
- 写操作失败文案透传平台响应体原因（`message` 与 `errors[]`），并脱敏回显令牌。

## 4\. Forgejo

- Forgejo 已与 Gitea 硬分叉，`providers/forgejo.rs` 为独立实现；当前端点结构与 Gitea v1 一致（含 `/repos/{owner}/{repo}/push_mirrors` 列表 / 创建 / 删除）， 后续差异各自演进。
- 推送镜像契约同 Gitea（`interval` 恒 `"0"`、`sync_on_commit` 恒 `true`）； Forgejo 额外校验 `remote_address` **不得内嵌凭据**（含 `user:token@` 直接拒绝）。
- 删除仓库 `DELETE /api/v1/repos/{owner}/{repo}`；详情 / 更新 / 建仓 / 迁移同 Gitea （迁移 `POST /api/v1/repos/{owner}/{repo}/transfer` `{new_owner}`，**待实测**）。

## 5\. GitLab

- API 根：`{base_url}/api/v4`（自动归一化补 `/api/v4`）
- 鉴权：`PRIVATE-TOKEN: <token>`（写操作需 `api` scope）

### 使用的接口

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/api/v4/projects?membership=true&min_access_level=40&page=&per_page=` | 仓库列表（服务端过滤 Maintainer+；归属从 `path_with_namespace` 去末段提取，支持子群组） |
| GET | `/api/v4/projects/{url-encoded path}` | 详情 / 存在性（404 = 不存在） |
| PUT | `/api/v4/projects/{url-encoded path}` | 更新元数据 `{description, visibility}`（`"private"` / `"public"`） |
| POST | `/api/v4/projects` | 建仓 `{name, path, description, visibility, namespace_id?}` |
| DELETE | `/api/v4/projects/{url-encoded path}` | 删除仓库（**202 即成功**，项目进入回收站；需 Owner） |
| PUT | `/api/v4/projects/{url-encoded path}/transfer` | 迁移仓库 `{namespace: 目标路径}`（多段原样；需 `api` scope + Owner；**未实测**） |
| GET | `/api/v4/projects/{url-encoded path}/remote_mirrors` | 镜像列表（`enabled`→`force`、`last_error` 非空→失败 1 次） |
| POST | `/api/v4/projects/{url-encoded path}/remote_mirrors` | 创建镜像 `{url: 带凭据目标地址, enabled}` |
| DELETE | `/api/v4/projects/{url-encoded path}/remote_mirrors/{mirror_id}` | 删除镜像（数字 id 字符串） |

### 行为说明

- 建仓时 owner 为配置用户名则省略 `namespace_id`；否则经 `GET /api/v4/namespaces?search=` 按 `full_path` 大小写不敏感匹配，命中后填入。
- 路径参数 `/` 编码 `%2F`；主页（website）不在 GitLab 更新载荷内。

## 6\. GitHub

- API 根：`https://api.github.com`；GHE 自建为 `{base}/api/v3`
- 鉴权：`Authorization: token <token>`，`Accept: application/vnd.github.v3+json`

### 使用的接口

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/user/repos?page=&per_page=` | 仓库列表（仅保留 `permissions.admin`） |
| GET | `/repos/{owner}/{repo}` | 详情 / 存在性 |
| PATCH | `/repos/{owner}/{repo}` | 更新元数据 `{description, homepage, private}` |
| POST | `/user/repos` 或 `/orgs/{owner}/repos` | 建仓 `{name, private, auto_init}` |
| DELETE | `/repos/{owner}/{repo}` | 删除仓库（需 `delete_repo` scope；**跟随 301/307 重定向**） |
| POST | `/repos/{owner}/{repo}/transfer` | 迁移仓库 `{new_owner}`（202 受理即成功；跟随 307；需 admin 权限；**待实测**） |
| GET | `/user` | 当前用户登录名（建仓端点判定） |

GitHub 仓库不支持配置推送镜像（不支持作为镜像载体），但可作为其他平台的镜像目标。

## 7\. AtomGit

- API 根：`https://api.atomgit.com/api/v5`
- 鉴权：`Authorization: Bearer <token>`；推送镜像创建/删除另需**网页令牌** （`web_token`，网页端内部 API 的登录态 Bearer，只能由用户从浏览器 F12 复制填入）

### 使用的接口

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/api/v5/user/repos?page=&per_page=` | 仓库列表（仅保留 `permission.admin`；响应 `private` 布尔、归属在 `namespace.path`） |
| GET | `/api/v5/repos/{owner}/{repo}` | 详情 / 存在性（含数字 `id`） |
| PATCH | `/api/v5/repos/{owner}/{repo}` | 更新元数据 `{name, description, homepage, private}`（先取详情回填显示名） |
| POST | `/api/v5/user/repos` 或 `/api/v5/orgs/{owner}/repos` | 建仓 `{name, path, public, auto_init, default_branch, description}` |
| DELETE | `/api/v5/repos/{owner}/{repo}` | 删除仓库（已实测有效） |
| POST | `/api/v5/repos/{owner}/{repo}/transfer` | 迁移仓库 `{new_owner}`（2xx 即成功；寻址用 `path`；**待实测**） |
| GET | `/api/v5/repos/{owner}/{repo}/push_remote_mirrors` | 推送镜像列表（url/force/is\_private/失败次数/时间戳） |
| POST | `web-api/api/v2/projects/{id}/push_remote_mirrors` | 创建镜像（网页令牌 + 浏览器 UA/Referer/Origin） |
| DELETE | `web-api/api/v2/projects/{id}/push_remote_mirrors/{mirror_id}` | 删除镜像（网页令牌；数字项目 id） |

### 行为说明

- **寻址与归属**：仓库寻址用 `path`（URL 路径段）；归属取 `namespace.path`。 `owner.login` 是创建者，转移后不更新，不得用于寻址或镜像目标初值。
- **网页端内部 API 用数字 id 寻址**：`web-api/api/v2/projects/{id}/…` （`id` 取 `GET /repos/{owner}/{repo}`）；路径形式 `{owner}%2F{repo}` 在仓库名 含点（如 `.github`）时会被 CloudWAF 拦成 418。
- **推送镜像写操作**：`url` 为 base64 编码的带凭据目标地址；`force` 控制强制同步； 创建载荷含 `project_id`（数字）。
- **限速**：滑动一分钟内最多创建 5 条推送镜像，客户端发请求前主动排队等待窗口 释放；单仓同时最多 5 条推送镜像（已达上限界面禁用「添加」）。
- 建仓载荷 `public` 为数字（与 `private` 取反）、`default_branch` 恒 `"main"`。

## 8\. CNB

- API 根：`https://api.cnb.cool`
- 鉴权：`Authorization: <token>`（无 Bearer 前缀），`Accept: application/vnd.cnb.api+json`

### 使用的接口

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/user/repos?page=&page_size=` | 仓库列表（当前令牌用户；响应 `path` 即 `org/repo` 全路径） |
| GET | `/{owner}/{repo}` | 详情 / 存在性（令牌需 `repo-basic-info:r` 等 scope） |
| PATCH | `/{owner}/{repo}` | 更新元数据 `{description, visibility}` |
| POST | `/{owner}/-/repos` | 建仓 `{name, description, visibility}` |
| DELETE | `/{owner}/{repo}` | 删除仓库（路径**无 `/-/`**；**必带 `x-cnb-identity-ticket` 请求头，空值也发**） |
| POST | `/{owner}/{repo}/-/transfer` | 迁移仓库 `{source, target}`（2xx 即成功；需 `repo-manage:rw,repo-code:rw`；**待实测**） |

### 行为说明

- 列表走 `/user/repos`（`/{owner}/-/repos` 会按 owner 拉取他人/组织仓库）。
- **scope 不足回 401**（`{"detail":"…Not enough scope. Required permissions: …","status":401}`） 而非 403；删除需 `repo-delete:rw`。
- **迁移**：`POST /{owner}/{repo}/-/transfer`，body `{"source":"<owner>/<repo>","target":"<目标归属>"}`， 需 `repo-manage:rw` 与 `repo-code:rw`；不发送删除专用的 `x-cnb-identity-ticket` 头。
- **删除受组织管控**：CNB 将「通过 Open API 删除组织下资源」归入危险操作且默认 关闭，开启页面为 `https://cnb.cool/<组织>/-/settings/groupControl`（多级归属取 路径首段顶层组织）；未开启时删除必然失败，错误提示会点名该开关。
- CNB 仓库不支持配置推送镜像（不作为镜像载体），但可作为镜像目标。

## 9\. Codeup

- API 根：`https://openapi-rdc.aliyuncs.com`
- 鉴权：`x-yunxiao-token: <token>`，且必须带 `Referer` / `Origin: https://codeup.aliyun.com`

### 使用的接口

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/oapi/v1/platform/organizations?perPage=100` | 组织列表（`id` 为字符串；ownerPath 首段大小写不敏感匹配组织名） |
| GET | `/oapi/v1/codeup/organizations/{orgId}/namespaces` | 群组列表（完整 owner 路径匹配，取 `namespace_id`） |
| GET | `/oapi/v1/codeup/organizations/{orgId}/repositories?page=&pageSize=` | 仓库列表（合并全部组织；直接数组或 `{result}` 包装；可见性 `visibilityLevel` 0 私有 / 10 企业内 / 20 开源） |
| POST | `/oapi/v1/codeup/organizations/{orgId}/repositories` | 建仓 `{name, path, namespace_id, visibility_level, description}` |
| PUT | `/oapi/v1/codeup/organizations/{orgId}/repositories/{repoId}` | 更新元数据（**PUT，PATCH 不可用**） |
| DELETE | `/oapi/v1/codeup/organizations/{orgId}/repositories/{repoId}` | 删除仓库（内部数字 id；2xx 还需响应体 `result == true`） |
| POST | `/oapi/v1/codeup/organizations/{orgId}/repositories/transfer` | 迁移仓库 `{groupId, repositoryId}`（2xx 且 `success`/`result` 非布尔 `false`；**待实测**） |

### 行为说明

- **建仓三步**：组织 → 群组 → 建仓。owner 为多段路径时必须命中对应群组， **未命中直接报错**，不带空 `namespace_id` 静默建到组织根；单段 owner 不查群组。
- **删除解析内部 id**：先按「仓库名 + 完整归属路径」在组织仓库列表解析 `repoId`， 解析不到即报错且不发起 DELETE（防同名不同群组误删）；平台权限不足时返回 **200 + `{"result":false}`**，必须校验 `result == true` 才算成功。
- **显示路径剥离首段组织名**（组织与内部群组常同名，`jetsung/jetsung/x` 显示为 `jetsung/x`），数据层保留完整归属路径；详情 / 更新 / 删除均依赖完整路径或内部 id。
- **迁移解析内部 id**：先按源组织 + 仓库列表定位 `repositoryId`（未命中零 POST）， 目标多段归属经目标组织命名空间解析 `groupId`（未命中零 POST），单段目标取目标 组织 `id`；响应 2xx 仍校验 `success`/`result`，明确为布尔 `false` 时上抛原因。
- Codeup 仓库不支持配置推送镜像（不作为镜像载体），但可作为镜像目标；镜像目标 路径首段用平台条目的「团队前缀」补全。
- 仓库网页地址由 `httpUrlToRepo` 去 `.git` 推导。

## 10\. 跨平台能力矩阵

| 能力 | Gitea | Forgejo | GitLab | GitHub | AtomGit | CNB | Codeup |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 仓库列表 / 详情 / 更新 | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| 建仓（个人 / 组织） | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅（组织→群组） |
| 删除仓库 | ✅ | ✅ | ✅（202） | ✅（跟随重定向） | ✅（实测） | ✅（需开关） | ✅（内部 id） |
| 仓库迁移 | ✅（待实测） | ✅（待实测） | ✅（待实测） | ✅（202，待实测） | ✅（待实测） | ✅（待实测） | ✅（内部 id，待实测） |
| 推送镜像载体（源仓库） | ✅ | ✅ | ✅ | ❌ | ✅（需网页令牌） | ❌ | ❌ |
| 作为镜像目标 | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅（团队前缀） |
| 多段归属（子群组） | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |

## 11\. 代码索引

| 文件 | 说明 |
| --- | --- |
| `src/providers/mod.rs` | `GitProvider` trait、工厂 `for_entry`、`supports_push_mirrors`、限流退避与错误文案/脱敏工具 |
| `src/providers/gitea.rs` | Gitea（含推送镜像 list/create/delete） |
| `src/providers/forgejo.rs` | Forgejo（独立实现） |
| `src/providers/gitlab.rs` | GitLab v4 |
| `src/providers/github.rs` | GitHub / GHE |
| `src/providers/atomgit.rs` | AtomGit（含网页令牌与镜像写节流） |
| `src/providers/cnb.rs` | CNB |
| `src/providers/codeup.rs` | 云效 Codeup |
| `src/logic.rs` | 地址预设、镜像路径推导、组织映射 |
