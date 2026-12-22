# REST API

!!! info "机器可读契约"

    本页以人工阅读为主；完整的机器可读 OpenAPI 3.0 契约见 [`openapi.yaml`](./openapi.yaml)，
    可直接导入 Swagger UI / Postman 等工具链消费。接口行为以源码为准，OpenAPI 供参考。

所有接口挂在 `/api` 根下（无 `/v1` 前缀）。除认证引导接口（`auth/status`、
`auth/setup`、`auth/login`、`auth/logout`）、`official-urls/{type}` 与 `version`
外均需会话 Cookie 鉴权（未登录返回 401）。错误响应统一为：

```json
{"ok": false, "message": "平台名称「Main」已存在"}
```

HTTP 400 表示业务校验失败（`message` 为中文原因，平台错误亦透传平台原文）；
401 未登录或会话过期；409 用于认证状态冲突（口令已设置 / 尚未设置）。
JSON 请求体解析失败同样返回 400 + 上述错误体。

## 认证（/api/auth）

| 方法 | 路径 | 说明 |
|---|---|---|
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
|---|---|---|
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

`PlatformDraft` 字段：`id`（编辑时非空；新增省略）、`name`、`platform_type`、
`base_url`、`web_url`、`username`、`team_prefix`、`token`、`web_token`、`org_map`
（`[{from, to}]`）。编辑时令牌留空表示沿用原值；**平台类型、访问地址与 API 基址
不可变更**（后端保留既有值）。保存成功返回 `PlatformView`（含 `masked_token`
与 `has_web_token`，不含明文令牌）。`platform_type` 取值：`gitea` / `forgejo` /
`gitlab` / `github` / `atomgit` / `cnb` / `codeup`。

```bash
curl -b cookie.txt -X POST http://127.0.0.1:18686/api/platforms \
  -H 'Content-Type: application/json' \
  -d '{"name": "主 Gitea", "platform_type": "gitea",
       "base_url": "https://gitea.com/api/v1", "web_url": "https://gitea.com",
       "username": "alice", "token": "..."}'
```

## 仓库

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/repos` | 当前选中平台的仓库缓存（`RepoSummary[]`，镜像 URL 已脱敏） |
| POST | `/api/refresh-repos` | 后台刷新仓库列表：`{platform_id}` → SSE `repos-loaded` |
| POST | `/api/fetch-repo-details` | 拉取单仓库详情：`{owner, name}` → SSE `repo-details-loaded` |
| POST | `/api/update-repo` | 更新元数据：`{owner, name, update:{description, website, private}}` → SSE `repo-updated` |
| POST | `/api/delete-repo` | 删除远端仓库：`{owner, name}`（与刷新互斥）→ SSE `repo-deleted` |
| GET | `/api/repo-deleting` | 删除互斥状态（布尔值） |

任务类接口立即返回 `{"ok": true}`，执行结果经 SSE 推送；删除进行中再次触发返回
400「仓库删除进行中」。更新元数据时 `description` / `website` 为 `null` 表示清空。

## 推送镜像

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/api/list-mirrors` | 刷新镜像列表：`{owner, repo_path}` → SSE `mirrors-loaded` |
| POST | `/api/add-mirror` | 添加镜像：`{target_platform_id, path, source_owner, source_repo}` |
| POST | `/api/remove-mirror` | 移除镜像：`{mirror_ref, source_owner, source_repo}` |
| GET | `/api/mirror-applying` | 镜像执行中状态（布尔值） |

添加/移除完成后推送 `operation-result` 与收尾 `mirrors-loaded`（`source: "action"`）。
仅支持推送镜像的源平台（AtomGit / Gitea / Forgejo / GitLab）可操作；目标平台
未填写用户名、AtomGit 缺网页令牌、单仓镜像已达 5 条等情形在派发前拦截并提示。

## 目标仓库

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/api/check-target-repo` | 检测目标仓库：`{target_platform_id, path, description}` → SSE `target-repo-checked` |
| POST | `/api/create-target-repo` | 在目标平台建仓：`{target_platform_id, path, private, description}` → `operation-result` |

`description` 为源仓库描述，随建仓载荷写入；检测/建仓均不自动设置镜像。

## 浏览器直达

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/api/open-in-browser` | 校验并回传目标 URL：`{url}` → `{url}`；前端 `window.open` 打开 |

服务端不执行任何外部命令（零子进程）；URL 为空返回 400。

## SSE 事件流（/api/events）

`GET /api/events`（需登录）返回 `text/event-stream`，事件名为 `event:` 字段，
数据为 JSON：

```
event: repos-loaded
data: {"platform_id":"…","repos":[…]}

event: operation-result
data: {"ok":false,"message":"…"}
```

| 事件名 | 载荷 | 说明 |
|---|---|---|
| `progress` | `{message}` | 限流退避等待提示（如「命中平台速率限制，3 秒后重试…」） |
| `repos-loaded` | `{platform_id, repos}` | 仓库列表刷新完成 |
| `repo-details-loaded` | `{platform_id, details}` | 单仓库详情加载完成 |
| `repo-updated` | `{platform_id, details}` | 元数据更新完成（同步后的最新详情） |
| `repo-deleted` | `{platform_id, owner, name}` | 远端仓库删除完成 |
| `mirrors-loaded` | `{platform_id, owner, repo_path, mirrors, source}` | 镜像列表或增删后的刷新（`source`: `list` / `action`） |
| `target-repo-checked` | `{target_platform_id, path, exists, description}` | 目标仓库存在性检测结果 |
| `operation-result` | `{ok, message}` | 通用操作结果 / 错误提示 |

事件载荷禁止携带明文令牌；仓库与镜像 URL 的凭据段在推送前剥除。
SSE 无重放：客户端断开期间的事件不补发，页面重连后以 `GET /api/repos` 等读取
内存缓存为准。
