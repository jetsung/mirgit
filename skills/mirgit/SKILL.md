---
name: mirgit
description: Operate a running MirGit server (multi-platform Git repository manager) through its MCP endpoint or REST API with a bearer token. Use when the user asks to list or inspect platforms and repositories, update repository metadata, create/delete/transfer repositories, manage push mirrors, or change MirGit global settings.
license: Apache-2.0
compatibility: Requires Python 3.9+ for the bundled helper script and HTTP/HTTPS access to a running MirGit instance. The access token is generated in MirGit "全局设置 → 访问令牌".
metadata:
  author: jetsung
  version: "1.0"
---

# MirGit

MirGit is a pure-API manager for Git repositories across Gitea, Forgejo, GitLab,
GitHub, AtomGit, CNB and Codeup. It never runs local `git` commands. All actions
go through the MirGit server over HTTP.

## Setup

Ask the user for the MirGit server URL and an access token. The token is
generated once in the web UI under **全局设置 → 访问令牌** (it is shown only
once; it is not read from environment variables or config files on the server).

Set these client-side environment variables:

```bash
export MIRGIT_URL="http://127.0.0.1:18686"
export MIRGIT_TOKEN="mgt_..."
```

Never print the token, send it to other hosts, or write it into files or
responses. The same token works for the MCP endpoint (`POST /mcp`) and for
protected REST API routes (`Authorization: Bearer <token>`).

## Bundled helper

`scripts/mirgit.py` is a self-contained Python 3 script (standard library only).
Run it from this skill directory (or use its full path).

```bash
# List available tools
python3 scripts/mirgit.py tools

# Call an MCP tool with JSON arguments
python3 scripts/mirgit.py call list_platforms
python3 scripts/mirgit.py call list_repos '{"platform_id":"p1","refresh":true}'

# Read an MCP resource
python3 scripts/mirgit.py resource mirgit://settings

# Call any REST endpoint with the bearer token
python3 scripts/mirgit.py api GET /api/settings
python3 scripts/mirgit.py api PUT /api/settings --body '{"request_timeout_secs":60}'
```

Use `--url` or `--token` to override the environment for one call. Use
`--args-file file.json` for large tool arguments. Exit codes: `0` success,
`2` usage/config error, `3` HTTP/network error, `4` MCP or tool error.

Prefer the MCP tools below for business operations: they run synchronously and
share validation, rate-limit backoff, mutex flags and cache updates with the
web UI. Use the REST helper when an action has no MCP tool (for example
platform CRUD, repository refresh, or reading SSE events).

## MCP tools

Arguments are JSON object keys. `platform_id` is optional in many tools; when
omitted, the server uses its currently selected platform. Passing `platform_id`
explicitly does not change the web UI selection.

| Tool | Arguments | Purpose |
| --- | --- | --- |
| `list_platforms` | none | List platforms (tokens masked) and the selected platform |
| `list_repos` | `platform_id?`, `refresh?` (default `false`) | List cached repositories; `refresh=true` fetches live data |
| `get_repo_details` | `platform_id?`, `owner`, `name` | Fetch live repository details |
| `get_settings` | none | Read `request_timeout_secs` |
| `update_repo` | `platform_id?`, `owner`, `name`, `description?`, `website?`, `private` | Update metadata; empty string or null clears description/website |
| `create_repo` | `platform_id`, `path`, `private?` (default `false`), `description?` | Create a target repository |
| `delete_repo` | `platform_id?`, `owner`, `name`, `confirm` | Permanently delete a repository; requires `confirm: true` |
| `transfer_repo` | `platform_id?`, `owner`, `name`, `new_owner`, `confirm` | Transfer repository ownership; requires `confirm: true` |
| `list_mirrors` | `platform_id?`, `owner`, `repo_path` | List push mirrors (URLs masked) |
| `add_mirror` | `platform_id?`, `owner`, `repo_path`, `target_platform_id`, `target_path` | Add a push mirror |
| `remove_mirror` | `platform_id?`, `owner`, `repo_path`, `mirror_ref` | Remove a push mirror |
| `update_settings` | `request_timeout_secs` (1-600) | Change the global request timeout |
| `update_platform` | `id`, `name?`, `web_url?`, `username?`, `team_prefix?`, `token?`, `web_token?`, `org_map?` | Partially update a platform (including `web_token`); omitted fields and blank token strings keep existing values; returns masked `PlatformView` |
| `create_platform` | `name`, `platform_type`, `token`, `base_url?`, `web_url?`, `username?`, `team_prefix?`, `web_token?`, `org_map?` | Create a platform; omitted URLs use that platform type's official preset; returns masked `PlatformView` |
| `delete_platform` | `id`, `confirm` | Delete a platform and clear its repository cache; requires `confirm: true` |

`owner` can contain multiple path segments (for example `group/subgroup`).
For push mirror tools, `repo_path` is the repository path on the source
platform (for example `owner/repo`).

### Safety rules

- `delete_repo` and `transfer_repo` are destructive. Call them only after the
  user explicitly confirms the exact platform, owner, repository and target.
  Do not set `confirm: true` on your own initiative.
- Without `confirm: true`, both tools return `isError` and send zero upstream
  requests.
- Repository transfer to a personal account on GitHub requires the recipient's
  acceptance; report that if relevant.
- Never use this skill to simulate clicks in a real web browser. Use the API.

## MCP resources

Resources are read-only local cache/configuration reads and make no upstream
network requests:

- `mirgit://platforms`
- `mirgit://settings`
- `mirgit://repos/{platform_id}`
- `mirgit://repo/{platform_id}/{owner}/{name}`
- `mirgit://mirrors/{platform_id}/{owner}/{repo}`

## REST examples

Protected REST endpoints accept `Authorization: Bearer <token>` or the web
session cookie. Common routes:

```bash
# Snapshot of platforms and settings
python3 scripts/mirgit.py api GET /api/config
# Repository cache of the selected platform
python3 scripts/mirgit.py api GET /api/repos
# Token management (status is masked; POST returns plaintext once)
python3 scripts/mirgit.py api GET /api/token
python3 scripts/mirgit.py api POST /api/token
```

Some REST write routes (refresh, update, delete, transfer, mirrors) are
asynchronous and return `{"ok": true}`; their results arrive on the SSE stream
`GET /api/events`. Prefer the corresponding MCP tools when possible.

## Errors

- Tool errors arrive as `{isError: true, content: [{text: "错误：…"}]}` and the
  helper exits with code `4`.
- HTTP 401 means a missing/invalid bearer token or an expired session. Ask the
  user to regenerate the token in **全局设置 → 访问令牌**.
- Platform errors are passed through with the upstream message. Report them
  without retrying destructively.

For full protocol details, inspect `tools/list` and `resources/templates/list`
with the helper, or see the MirGit API documentation.
