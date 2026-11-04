# 平台

各平台的 OpenAPI 规范与 mirrord 实际使用的 API（基址 / 鉴权 / 端点）。
新增或调整平台接口后，请同步更新对应栏目的“使用到的 API”。

## Gitea
- 文档： https://gitea.com/api/swagger 
- OpenAPI： https://gitea.com/openapi3.v1.json

### 使用到的 API
- API 根：`{base_url}/api/v1`（base_url 可为站点根或带 `/api/v1`，自动归一化）
- 鉴权：`Authorization: token <token>`
- `GET  /api/v1/user/repos?page=&limit=` —— 仓库列表（分页到空页，仅保留 `permissions.admin`）
- `GET  /api/v1/repos/{owner}/{repo}` —— 仓库详情 / 存在性（404 = 不存在）
- `PATCH /api/v1/repos/{owner}/{repo}` —— 更新元数据，载荷 `{description, website, private}`
- `POST /api/v1/user/repos`（owner 为令牌用户）或 `POST /api/v1/orgs/{owner}/repos` —— 建仓，载荷 `{name, private, auto_init}`（携带源仓库描述）
- `GET  /api/v1/user` —— 当前用户登录名（建仓端点判定）
- `GET  /api/v1/repos/{owner}/{repo}/push_mirrors` —— 推送镜像列表（`remote_address`→`url`、`sync_on_commit`→`force`、`last_error` 非空→失败 1 次）
- `POST /api/v1/repos/{owner}/{repo}/push_mirrors` —— 创建镜像，载荷 `{remote_address, remote_username, remote_password, sync_on_commit}`（从带凭据 URL 拆解）
- `DELETE /api/v1/repos/{owner}/{repo}/push_mirrors/{remote_name}` —— 删除镜像（`remote_name` 取列表响应）

## Forgejo
- 文档： https://v17.next.forgejo.org/api/swagger 
- OpenAPI： https://v17.next.forgejo.org/swagger.v1.json

### 使用到的 API
> Forgejo 已与 Gitea 硬分叉，独立实现（`providers/forgejo.rs`）；当前端点结构与 Gitea 一致，后续差异各自演进。
- API 根：`{base_url}/api/v1`
- 鉴权：`Authorization: token <token>`
- 端点与 Gitea 相同（含 `/repos/{owner}/{repo}/push_mirrors` 推送镜像 list/create/delete）

## GitLab
- 文档： https://docs.gitlab.com/api/rest/ 
- OpenAPI： https://gitlab.com/gitlab-org/api-docs/-/raw/main/public/openapi_v3.json

### 使用到的 API
- API 根：`{base_url}/api/v4`（自动归一化补 `/api/v4`）
- 鉴权：`PRIVATE-TOKEN: <token>`
- `GET  /api/v4/projects?membership=true&min_access_level=40&page=&per_page=` —— 仓库列表（服务端过滤 Maintainer+ 即管理权限；分页到空页；归属从 `path_with_namespace` 去末段提取，支持子群组）
- `GET  /api/v4/projects/{url-encoded path}` —— 详情 / 存在性（路径 `/` 编码为 `%2F`；404 = 不存在）
- `PUT  /api/v4/projects/{url-encoded path}` —— 更新元数据，载荷 `{description, visibility}`（`"private"` / `"public"`）
- `POST /api/v4/projects` —— 建仓，载荷 `{name, path, description, visibility, namespace_id?}`（owner 为配置用户名时省略 `namespace_id`；否则经 `GET /api/v4/namespaces?search=` 按 `full_path` 大小写不敏感匹配，载荷携带源仓库描述）
- `GET  /api/v4/projects/{url-encoded path}/remote_mirrors` —— 推送镜像列表（`enabled`→`force`、`last_error` 非空→失败 1 次）
- `POST /api/v4/projects/{url-encoded path}/remote_mirrors` —— 创建镜像，载荷 `{url: 带凭据目标地址, enabled}`
- `DELETE /api/v4/projects/{url-encoded path}/remote_mirrors/{mirror_id}` —— 删除镜像（数字 id 字符串）

## AtomGit
- 文档： https://atomgit-api-doc.atomgit.com/ 
- OpenAPI： https://raw.atomgit.com/jetsung/atomgit-docs-scraper/raw/main/output/openapi.json

### 使用到的 API
- API 根：`https://api.atomgit.com/api/v5`（自动归一化补 `/api/v5`）
- 鉴权：`Authorization: Bearer <token>`
- `GET  /api/v5/user/repos?page=&per_page=` —— 仓库列表（分页到空页，仅保留 `permission.admin`；响应可见性为 `private` 布尔、归属在 `namespace.path`）
- `GET  /api/v5/repos/{owner}/{repo}` —— 详情 / 存在性
- `PATCH /api/v5/repos/{owner}/{repo}` —— 更新元数据，载荷 `{description, website, public}`（`public` 为数字）
- `POST /api/v5/user/repos`（owner 为配置用户名）或 `POST /api/v5/orgs/{owner}/repos` —— 建仓，载荷 `{name, path, public, auto_init, default_branch, description}`（`public` 为数字、与 `private` 取反）

## GitHub
- 文档： https://docs.github.com/en/rest/quickstart

### 使用到的 API
- API 根：`https://api.github.com`（GHE 自建为 `{base}/api/v3`）
- 鉴权：`Authorization: token <token>`，`Accept: application/vnd.github.v3+json`
- `GET  /user/repos?page=&per_page=` —— 仓库列表（分页到空页，仅保留 `permissions.admin`）
- `GET  /repos/{owner}/{repo}` —— 详情 / 存在性
- `PATCH /repos/{owner}/{repo}` —— 更新元数据，载荷 `{description, homepage, private}`
- `POST /user/repos`（owner 为配置用户名）或 `POST /orgs/{owner}/repos` —— 建仓，载荷 `{name, private, auto_init}`
- `GET  /user` —— 当前用户登录名

## CNB
- 文档： https://api.cnb.cool/
- OpenAPI： https://api.cnb.cool/swagger.json

### 使用到的 API
> 建仓端点来自参考实现；列表/详情/更新端点为 REST 风格推导，待真实实例校准。

- API 根：`https://api.cnb.cool`
- 鉴权：`Authorization: <token>`（无 Bearer 前缀），`Accept: application/vnd.cnb.api+json`
- `GET  /{owner}/-/repos?page=&per_page=` —— 仓库列表
- `GET  /{owner}/{repo}` —— 详情 / 存在性
- `PATCH /{owner}/{repo}` —— 更新元数据，载荷 `{description, visibility}`
- `POST /{owner}/-/repos` —— 建仓，载荷 `{name, description, visibility}`（`"public"` / `"private"`）

## Codeup
- 文档： https://help.aliyun.com/zh/yunxiao/developer-reference/api-devops-2021-06-25-overview

### 使用到的 API
> 建仓载荷与更新端点为 OpenAPI 风格推导（参考实现在此截断），待真实实例校准。

- API 根：`https://openapi-rdc.aliyuncs.com`
- 鉴权：`x-yunxiao-token: <token>`，且必须带 `Referer` / `Origin: https://codeup.aliyun.com`
- `GET  /oapi/v1/platform/organizations?perPage=100` —— 组织列表（ownerPath 首段大小写不敏感匹配组织名）
- `GET  /oapi/v1/codeup/organizations/{orgId}/namespaces` —— 群组列表（完整 ownerPath 匹配 `pathWithNamespace`/`webUrl`，取 `namespace_id`）
- `GET  /oapi/v1/codeup/organizations/{orgId}/repositories?page=&pageSize=` —— 组织仓库列表（合并全部组织；响应兼容直接数组与 `{result}` 包装；可见性 `visibilityLevel`：0 私有 / 10 企业内 / 20 开源）
- `POST /oapi/v1/codeup/organizations/{orgId}/repositories` —— 建仓，载荷 `{name, path, namespace_id, visibility_level, description}`
- 存在性 / 详情：组织仓库列表内按 `path`/`name` 与归属路径匹配
