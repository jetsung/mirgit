# REST API

> [!NOTE]
>
> **机器可读契约**
>
> 本页以人工阅读为主；完整的机器可读 OpenAPI 3.0 契约见 [`openapi.yaml`](<https://mirgit.gcli.cn/openapi.yaml>)， 可直接导入 Swagger UI / Postman 等工具链消费。接口行为以源码为准，OpenAPI 供参考。

所有接口挂在 `/api` 根下（无 `/v1` 前缀）；例外是 MCP 端点在**根路径 `/mcp`**（不在 `/api` 下），使用 Bearer 令牌认证而非会话 Cookie（见下文「MCP 服务」）。 除认证引导接口（`auth/status`、 `auth/setup`、`auth/login`、`auth/logout`）、`official-urls/{type}` 与 `version` 外均需鉴权：会话 Cookie，或设置页生成的访问令牌 （`Authorization: Bearer <token>`，与 `/mcp` 共用同一令牌）；未认证返回 401。 错误响应统一为：

```json
{"ok": false, "message": "平台名称「Main」已存在"}
```

HTTP 400 表示业务校验失败（`message` 为中文原因，平台错误亦透传平台原文）； 401 未登录、会话过期或访问令牌无效（附带 `WWW-Authenticate: Bearer`）；409 用于认证状态冲突 （口令已设置 / 尚未设置）。 JSON 请求体解析失败同样返回 400 + 上述错误体。

## 认证（/api/auth）

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/auth/status` | 状态：`{password_set, authenticated}` |
| POST | `/api/auth/setup` | 首次设置管理员口令（口令至少 6 位；已设置返回 409） |
| POST | `/api/auth/login` | 校验口令并建立会话（错误口令返回 401「口令错误」） |
| POST | `/api/auth/logout` | 清除会话 |

```bash
# 登录并保持会话
curl -c cookie.txt -X POST http://127.0.0.1:18686/api/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"password": "your-password"}'
```

## 平台与设置

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/config` | 配置快照：`{platforms: PlatformView[]}`（令牌脱敏） |
| POST | `/api/platforms` | 新增或编辑平台（请求体 `PlatformDraft`；名称全局唯一） |
| POST | `/api/platforms/reorder` | 平台排序（请求体为 id 数组；集合须与现有平台完全一致） |
| DELETE | `/api/platforms/{id}` | 删除平台并清理其仓库缓存 |
| GET | `/api/settings` | 全局设置：`{request_timeout_secs}` |
| PUT | `/api/settings` | 保存全局设置（超时立即生效） |
| POST | `/api/select-platform` | 选中源平台：`{platform_id}` |
| GET | `/api/selected-platform` | 当前选中平台 id（字符串或 `null`） |
| GET | `/api/official-urls/{platform_type}` | 平台地址预设：`{api, web, fixed}` |
| GET | `/api/version` | 服务版本号：`{version}` |

`PlatformDraft` 字段：`id`（编辑时非空；新增省略）、`name`、`platform_type`、 `base_url`、`web_url`、`username`、`team_prefix`、`token`、`web_token`、`org_map` （`[{from, to}]`）。编辑时令牌留空表示沿用原值；**平台类型、访问地址与 API 基址 不可变更**（后端保留既有值）。保存成功返回 `PlatformView`（含 `masked_token` 与 `has_web_token`，不含明文令牌）。`platform_type` 取值：`gitea` / `forgejo` / `gitlab` / `github` / `atomgit` / `cnb` / `codeup`。

```bash
curl -b cookie.txt -X POST http://127.0.0.1:18686/api/platforms \
  -H 'Content-Type: application/json' \
  -d '{"name": "主 Gitea", "platform_type": "gitea",
       "base_url": "https://gitea.com/api/v1", "web_url": "https://gitea.com",
       "username": "alice", "token": "..."}'
```

## 仓库

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/repos` | 当前选中平台的仓库缓存（`RepoSummary[]`，镜像 URL 已脱敏） |
| POST | `/api/refresh-repos` | 后台刷新仓库列表：`{platform_id}` → SSE `repos-loaded` |
| POST | `/api/fetch-repo-details` | 拉取单仓库详情：`{owner, name}` → SSE `repo-details-loaded` |
| POST | `/api/update-repo` | 更新元数据：`{owner, name, update:{description, website, private}}` → SSE `repo-updated` |
| POST | `/api/delete-repo` | 删除远端仓库：`{owner, name}`（与刷新互斥）→ SSE `repo-deleted` |
| GET | `/api/repo-deleting` | 删除互斥状态（布尔值） |
| POST | `/api/transfer-repo` | 迁移仓库归属：`{owner, name, new_owner}`（与删除/迁移互斥）→ SSE `repo-transferred` |
| GET | `/api/repo-transferring` | 迁移互斥状态（布尔值） |

任务类接口立即返回 `{"ok": true}`，执行结果经 SSE 推送；删除进行中再次触发返回 400「仓库删除进行中」，迁移与删除共享互斥（迁移进行中返回「仓库迁移进行中」）。 更新元数据时 `description` / `website` 为 `null` 表示清空。

## 推送镜像

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| POST | `/api/list-mirrors` | 刷新镜像列表：`{owner, repo_path}` → SSE `mirrors-loaded` |
| POST | `/api/add-mirror` | 添加镜像：`{target_platform_id, path, source_owner, source_repo}` |
| POST | `/api/remove-mirror` | 移除镜像：`{mirror_ref, source_owner, source_repo}` |
| GET | `/api/mirror-applying` | 镜像执行中状态（布尔值） |

添加/移除完成后推送 `operation-result` 与收尾 `mirrors-loaded`（`source: "action"`）。 仅支持推送镜像的源平台（AtomGit / Gitea / Forgejo / GitLab）可操作；目标平台 未填写用户名、AtomGit 缺网页令牌、单仓镜像已达 5 条等情形在派发前拦截并提示。

## 目标仓库

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| POST | `/api/check-target-repo` | 检测目标仓库：`{target_platform_id, path, description}` → SSE `target-repo-checked` |
| POST | `/api/create-target-repo` | 在目标平台建仓：`{target_platform_id, path, private, description}` → `operation-result` |

`description` 为源仓库描述，随建仓载荷写入；检测/建仓均不自动设置镜像。

## 浏览器直达

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| POST | `/api/open-in-browser` | 校验并回传目标 URL：`{url}` → `{url}`；前端 `window.open` 打开 |

服务端不执行任何外部命令（零子进程）；URL 为空返回 400。

## 访问令牌

访问令牌管理接口位于 `/api/token`，同时用于根路径 `/mcp` 端点与受保护的 REST API （`Authorization: Bearer <token>`）。 协议为无状态 Streamable HTTP + JSON-RPC 2.0 子集（2025-era：`2025-03-26` / `2025-06-18` / `2025-11-25`），不分配 `Mcp-Session-Id`、不提供 SSE 流与会话删除。

### 令牌管理（会话 Cookie 或 Bearer 令牌）

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/token` | 状态：`{enabled, source, masked_token}`；`source` 取值 `settings` / `none`，`masked_token` 仅末 4 位可见（未启用为空串） |
| POST | `/api/token` | 生成并保存新令牌：`{token, masked_token, source}`；明文 `token` **仅本次返回一次** |
| DELETE | `/api/token` | 清除数据库中的令牌：`{ok: true}`（清除后 `/mcp` 与 Bearer API 鉴权均失效） |

令牌只保存在数据库 `settings.mcp_token`（设置页生成，不提供环境变量或配置文件配置）； 未配置时 `/mcp` 返回 401，REST API 仅接受会话 Cookie。同一令牌可用于 `/mcp` 与 受保护的 REST API：`Authorization: Bearer <token>`。

```bash
# 生成访问令牌（需先登录，cookie.txt 见上文）
curl -b cookie.txt -X POST http://127.0.0.1:18686/api/token
```

## MCP 服务

MCP（Model Context Protocol）端点位于**根路径 `/mcp`**（不在 `/api` 下），使用 Bearer 令牌认证而非会话 Cookie。

### 端点（POST /mcp）

- 认证：`Authorization: Bearer <token>`；缺失/错误/未配置返回 `401` + `WWW-Authenticate: Bearer`。
- Origin 校验（认证前）：携带 `Origin` 且其 `host[:port]` 与 `Host` 不一致（或 `Origin: null` / 非 http(s) / 带路径）返回 `403`；无 `Origin` 的客户端放行。
- 请求体为**单条** JSON-RPC 2.0 消息（不支持批量数组）；响应 `application/json`。 无 `id` 的通知返回 `202` 空体；`GET` / `DELETE /mcp` 返回 `405`（`Allow: POST`）。
- 协议方法：`initialize`（版本协商，回显支持版本 `2025-11-25` / `2025-06-18` / `2025-03-26` 或服务端最高版本）、`notifications/initialized`、`ping`、`tools/list`、 `tools/call`、`resources/list`、`resources/templates/list`、`resources/read`。
- 错误码：`-32700` 非法 JSON（HTTP 400，`id: null`）、`-32600` 非法请求、`-32601` 方法 不存在、`-32602` 非法参数（含未知工具/未知资源 URI/未知平台）、`-32603` 内部错误； 工具业务/参数错误走 `tools/call` 结果 `isError: true`（文本「错误：…」），不当作协议错误。

```bash
TOKEN='mgt_…'
# 握手
curl -X POST http://127.0.0.1:18686/mcp \
  -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"0"}}}'

# 列出工具 / 调用工具
curl -X POST http://127.0.0.1:18686/mcp \
  -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'

curl -X POST http://127.0.0.1:18686/mcp \
  -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_repos","arguments":{}}}'
```

### 工具与资源

| 工具 | 参数 | 说明 |
| --- | --- | --- |
| `list_platforms` | 无 | 平台列表（令牌脱敏）与当前选中平台 |
| `list_repos` | `platform_id?`、`refresh?`（默认 `false`） | 默认读缓存；`refresh=true` 实时刷新并落库 |
| `get_repo_details` | `platform_id?`、`owner`、`name` | 实时拉取仓库详情 |
| `get_settings` | 无 | `{request_timeout_secs}` |
| `update_repo` | `platform_id?`、`owner`、`name`、`description?`、`website?`、`private` | 更新元数据并返回最新详情（空串/null 清空描述与主页） |
| `create_repo` | `platform_id`、`path`、`private?`、`description?` | 目标平台建仓，不自动设置镜像 |
| `delete_repo` | `platform_id?`、`owner`、`name`、`confirm` | 不可逆；`confirm` 非 `true` 时返回 `isError` 且零请求 |
| `transfer_repo` | `platform_id?`、`owner`、`name`、`new_owner`、`confirm` | 迁移仓库归属（支持多段目标路径）；`confirm` 非 `true` 时返回 `isError` 且零请求；与删除/迁移互斥 |
| `list_mirrors` | `platform_id?`、`owner`、`repo_path` | 镜像列表（URL 脱敏）；不支持推送镜像的平台返回 `isError` |
| `add_mirror` | `platform_id?`、`owner`、`repo_path`、`target_platform_id`、`target_path` | 添加镜像，复用全部前置校验 |
| `remove_mirror` | `platform_id?`、`owner`、`repo_path`、`mirror_ref` | 移除镜像 |
| `update_settings` | `request_timeout_secs` | 1–600 校验，立即生效并落库 |
| `update_platform` | `id`、`name?`、`web_url?`、`username?`、`team_prefix?`、`token?`、`web_token?`、`org_map?` | 部分更新平台信息（含网页令牌）；省略字段与空令牌串沿用原值，返回脱敏平台视图 |

成功结果：`{content: [{type: "text", text: <格式化 JSON>}], structuredContent?: …}`； 失败结果：`{content: [{type: "text", text: "错误：…"}], isError: true}`。 `platform_id` 缺省取当前选中平台，显式传入不改变 Web 端选中态。

资源只读本地缓存（不发起平台网络请求，`application/json`，凭据脱敏）：

| 资源 / 模板 | 说明 |
| --- | --- |
| `mirgit://platforms` | 平台列表（脱敏）与当前选中平台 |
| `mirgit://settings` | 全局设置 `{request_timeout_secs}` |
| `mirgit://repos/{platform_id}` | 该平台缓存的仓库摘要数组 |
| `mirgit://repo/{platform_id}/{owner}/{name}` | 缓存中匹配的仓库行（`owner` 可含 `/` 多段） |
| `mirgit://mirrors/{platform_id}/{owner}/{repo}` | 缓存仓库行的镜像列表（不支持推送镜像的平台返回空数组） |

未知 URI/平台/仓库不在缓存 → JSON-RPC `-32602`（`error.data.uri` 回传 URI）。

### 客户端配置示例

```json
{
  "mcpServers": {
    "mirgit": {
      "url": "http://127.0.0.1:18686/mcp",
      "headers": {
        "Authorization": "Bearer mgt_…"
      }
    }
  }
}
```

公网部署请经 TLS 反向代理暴露 `/mcp`。工具调用为同步等待，长操作（刷新仓库、 AtomGit 镜像排队）可能耗时数十秒，客户端超时需相应放宽。

## SSE 事件流（/api/events）

`GET /api/events`（需登录）返回 `text/event-stream`，事件名为 `event:` 字段， 数据为 JSON：

```text
event: repos-loaded
data: {"platform_id":"…","repos":[…]}

event: operation-result
data: {"ok":false,"message":"…"}
```

| 事件名 | 载荷 | 说明 |
| --- | --- | --- |
| `progress` | `{message}` | 限流退避等待提示（如「命中平台速率限制，3 秒后重试…」） |
| `repos-loaded` | `{platform_id, repos}` | 仓库列表刷新完成 |
| `repo-details-loaded` | `{platform_id, details}` | 单仓库详情加载完成 |
| `repo-updated` | `{platform_id, details}` | 元数据更新完成（同步后的最新详情） |
| `repo-deleted` | `{platform_id, owner, name}` | 远端仓库删除完成 |
| `repo-transferred` | `{platform_id, owner, name, new_owner, new_full_name}` | 远端仓库迁移完成（`owner`/`name` 为旧身份，`new_owner`/`new_full_name` 为新身份） |
| `mirrors-loaded` | `{platform_id, owner, repo_path, mirrors, source}` | 镜像列表或增删后的刷新（`source`: `list` / `action`） |
| `target-repo-checked` | `{target_platform_id, path, exists, description}` | 目标仓库存在性检测结果 |
| `operation-result` | `{ok, message}` | 通用操作结果 / 错误提示 |

事件载荷禁止携带明文令牌；仓库与镜像 URL 的凭据段在推送前剥除。 SSE 无重放：客户端断开期间的事件不补发，页面重连后以 `GET /api/repos` 等读取 内存缓存为准。
