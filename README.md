# mirrord

多平台 Git 仓库纯 API 管理器 —— 一个基于 Rust + egui（eframe）的桌面应用，
用于在同一个界面中管理多个 Git 托管平台（Gitea / Forgejo / GitLab / GitHub /
AtomGit / CNB / 云效 Codeup）上的仓库。

> **核心原则：纯 API 管理器。** mirrord 绝不执行本地 `git` 命令（clone / push 等），
> 所有仓库操作仅通过远程平台的 REST API 完成。唯一允许的子进程调用是
> `open_in_browser()`（xdg-open / open / cmd start），用于在浏览器中打开仓库页面。

## 功能特性

- **多平台接入**：在一个应用中配置多个平台条目（官方站点或自建实例均可），
  每个条目包含名称、平台类型、站点地址、API 基址、用户名与访问令牌。
- **仓库列表**：自动分页拉取当前令牌可访问的全部仓库，仅保留管理员权限
  （admin）的仓库；列表缓存至本地（`~/.cache/mirrord/平台名称.json`），
  下次启动秒开。
- **仓库详情与元数据编辑**：查看并修改仓库的描述（Description）、
  主页（Homepage）与可见性（Private / Public）。
- **镜像目标管理**：为仓库配置镜像目标平台，目标仓库不存在时可在目标
  平台自动建仓（个人用户或组织端点自动判定）。
- **浏览器直达**：平台站点与仓库页面一键在默认浏览器中打开。

## 支持平台

| 平台 | 类型值 | 鉴权头 | 备注 |
| --- | --- | --- | --- |
| Gitea | `gitea` | `Authorization: token <t>` | 用户配置 API 基址（如 `…/api/v1`） |
| Forgejo | `forgejo` | `Authorization: token <t>` | 与 Gitea 同源但独立实现 |
| GitHub | `github` | `Authorization: token <t>` | GHE 自动补 `/api/v3` |
| GitLab | `gitlab` | `PRIVATE-TOKEN: <t>` | 列表按 `min_access_level=40` 服务端过滤 |
| AtomGit | `atomgit` | `Authorization: Bearer <t>` | API 根 `https://api.atomgit.com/api/v5` |
| CNB | `cnb` | `Authorization: <t>`（无前缀） | API 根 `https://api.cnb.cool` |
| 云效 Codeup | `codeup` | `x-yunxiao-token: <t>` | 仓库归属组织，建仓需组织/群组匹配 |

## 界面布局

- **左侧平台栏**：平台条目列表（右键菜单：访问 / 编辑 / 删除），
  选中后显示站点 / API / 脱敏令牌，下方紧接「添加平台」；底部固定「设置」入口（管理代理设置与关于信息）。
- **顶栏**：当前平台、加载指示（仅刷新时）、刷新按钮与瞬时消息提示。
- **中央仓库表**：仓库 / 描述 / 可见性 / 最后更新 四列，
  支持按路径、描述或可见性关键词搜索过滤与匹配计数；支持点击表头进行单列升降序排序；
  仓库名右键可访问或打开编辑弹窗。
- **右侧编辑器**：选中仓库后出现，编辑描述 / 主页 / 可见性及镜像目标区。
- **平台窗体**：添加 / 编辑平台（名称全局唯一校验，保存成功关闭窗体，
  失败窗体内提示并保持打开）；删除平台需确认，会同步清理关联映射与缓存文件。

## 构建与运行

依赖 Rust 1.85+（edition 2024）：

```bash
# 开发运行
cargo run

# 发布构建
cargo build --release

# 运行测试（含 mockito 模拟的 provider 单测）
cargo test
```

## 配置与缓存

| 内容 | 路径 | 说明 |
| --- | --- | --- |
| 应用配置 | `~/.config/mirrord/config.json` | 平台条目等持久化配置 |
| 仓库缓存 | `~/.cache/mirrord/平台名称.json` | 内容 `{"platform_id", "repos"}` |

- 配置与缓存均为**原子写盘**：先写 `.tmp` 再 `rename`。
- 缓存文件名由平台名称净化非法字符生成；平台改名时同步重命名缓存，
  删除平台时删除缓存；损坏的缓存文件直接跳过。

## 项目结构

```
src/
├── main.rs          # 入口：日志初始化、tokio runtime、eframe 启动
├── app.rs           # 主界面（UI 布局、状态管理、网络任务派发）
├── models.rs        # 强类型模型（平台条目、仓库摘要/详情、元数据更新）
├── config.rs        # 配置加载与原子保存
├── cache.rs         # 仓库缓存读写（原子写盘）
└── providers/       # 各平台 REST API 实现
    ├── mod.rs       # GitProvider 统一 trait 与 provider 工厂
    ├── gitea.rs     # Gitea
    ├── forgejo.rs   # Forgejo
    ├── gitlab.rs    # GitLab
    ├── github.rs    # GitHub
    ├── atomgit.rs   # AtomGit
    ├── cnb.rs       # CNB
    └── codeup.rs    # 云效 Codeup
```

## 设计约束（开发须知）

1. **纯 API**：不执行本地 `git` 命令；唯一例外是 `open_in_browser()`。
2. **令牌脱敏**：UI 与 `tracing` 日志中的令牌必须经 `mask_token()` /
   `PlatformEntry::masked_token()` 处理（仅末 4 位可见）；provider 的
   `Debug` 手动实现且不得输出裸令牌；`authenticated_clone_url()` 含
   明文令牌，仅供导出，禁止写入日志或 UI 常驻文本。
3. **UI 渲染永不阻塞**：网络操作一律 `runtime.spawn`，结果经
   `std::sync::mpsc` 回传，`update()` 帧内 `try_recv` 排空；共享状态为
   `Arc<Mutex<AppState>>`，任务体内不持锁。
4. **配置原子写盘**：写 `.tmp` 后 `rename`。
5. **强类型、零 unwrap**：错误经 `anyhow` 上抛并在 UI 顶栏/窗体显示。
6. **配置向后兼容**：`PlatformEntry` 新增字段必须 `#[serde(default)]`。

## 许可证

待定（TBD）。
