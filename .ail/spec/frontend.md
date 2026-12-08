# 官方内置原生工作台（`web/`）

本篇写定官方内置原生工作台（`web/`）、`@ail/ui-sdk`、UIPlugin v1 运行期边界与静态报告组件的实现：产物、目录与分层、门禁、模块与接口、数据、视图、后端联动与实施顺序。上位约束是上游已封板的 `frontend/doctrine.md` 与 `frontend/plugin-boundary.md`（原则、四零红线、技术底座、四象限、三档自由度、双通道），这里不复述，只写本仓的落地。工作台从零重建，不迁旧 `ui/` 的代码与测试，不为旧主题、旧插件、旧 `ail-ui.json`、`globalThis.__AIL_SHARED__`、旧报告外部评审协议与旧前端测试夹具保留任何兼容（用户定）。

## 1. 产物与构建

- **命令**：`npm --prefix web ci`；`npm --prefix web run lint`（ESLint 与 CSS 零注释检查）；`run typecheck`（`tsc --noEmit`）；`test`（Vitest）；`build`（Vite）；`e2e`（真二进制走查，第 13 节）。`build` 不经 `crates/ail-daemon/ui-builder/`，那是源码插件的构建器（第 7 节）。
- **产物 `web/dist/`**（`ail-ui` 嵌入，`architecture.md` 3.11）：
  - `index.html`：`<head>` 里第一个脚本元素是 `<script type="importmap">`，把 `react`、`react/jsx-runtime`、`react-dom`、`react-dom/client`、`@ail/ui-sdk` 映射到 `/assets/` 下的共享模块；所有 `<script type="module">` 与 `<link rel="modulepreload">` 在它之后。
  - `assets/`：外壳入口与 chunk；共享模块（React 与 React DOM 的唯一运行时 chunk、`react`/`react/jsx-runtime`/`react-dom`/`react-dom/client` 的薄重导出、`@ail/ui-sdk` 单实例）；懒加载 chunk（DAG 画布、终端、Markdown 与代码高亮）。外壳自己也经裸名 `@ail/ui-sdk` 引用 SDK（Vite 别名到源码、单独成入口），保证外壳与插件拿到同一个模块实例。
  - `shell.json`：`{schemaVersion: 1, hostApiVersion, apiContract, commit}`，由 `scripts/shell-meta.mjs` 在 `build` 末尾写入；Desk 收热更外壳与 `ail-ui` 嵌入时都按它核对 API 契约（`architecture.md` 3.11「外壳热更」）。
  - `static/`：报告组件（`sdk.js`、`kit/review.js`、`kit/present.js` 由 `web/report-kit/` 构建；`kit/*.css`、`kit/*.svg` 原样复制）、图标与 PWA 清单（`web/static/` 原样复制）。
- **离线**：产物零外部地址（门禁 5）；字体、图标、Markdown 与代码高亮的资源都打进产物。
- **依赖**（`package.json` 写精确版本、不写 `^`/`~`，锁在 `web/package-lock.json`；加依赖写理由）：`react`、`react-dom` 19.3；`typescript` 5.9；`vite` 8、`@vitejs/plugin-react`；`vitest`、`happy-dom`（组件测试的 DOM 环境）、`@testing-library/react` 与它的 peer `@testing-library/dom`（门禁 `ail/no-direct-io` 也管 `test/`，组件测试不碰全局 `document`，由它建容器、包 `act`、清理）；`tsx`（工具链的 `.mjs` 入口经它的 `register()` 加载 TS 实现：构建机的 Node 不带类型擦除）；`eslint` 9.39、`@eslint/js`、`typescript-eslint` 8、`eslint-plugin-react` 7.37、`eslint-plugin-react-hooks`、`globals`；`zustand` 5；`@tanstack/react-query` 5；`zod` 4；`@radix-ui/react-dialog`、`-popover`、`-dropdown-menu`、`-select`、`-tooltip`；`@tanstack/react-virtual` ≥ 3.14.32（要它的 `anchorTo: "end"`）；`flexlayout-react` 0.11.2（中栏页签宿主，第 8 节）；`@xyflow/react` 13、`@dagrejs/dagre`；`@xterm/xterm` 6、`@xterm/addon-fit`、`@xterm/addon-search`（终端页内搜索）、`@xterm/addon-web-links`（终端里的链接可点）；`react-markdown`、`remark-gfm`；`prism-react-renderer`；`diff`。
- **`tsconfig`**：`strict`、`noUncheckedIndexedAccess`、`noImplicitOverride`、`noFallthroughCasesInSwitch`、`verbatimModuleSyntax`。

## 2. 目录与分层

```text
web/
  index.html  vite.config.ts  eslint.config.mjs  tsconfig.json  package.json
  eslint-rules/    本地 ESLint 规则（ail/*）
  scripts/         门禁脚本：CSS 零注释、开源纯净
  src/
    main.tsx       入口：用浏览器适配器组装 DeskRuntime 并挂载外壳
    platform/      浏览器适配器：全仓唯一碰全局 I/O 的地方
    domain/        纯 TS（无 React、无 DOM）：协议 Schema、DeskClient、LiveClient、失效、DeskState、偏好、草稿、对话流、World、交互流、命令
    runtime/       DeskRuntime 组装、React 绑定（Hook）
    sdk/           @ail/ui-sdk 源码：公开类型、Hook、组件、运行时 Context
    plugins/       UIPlugin 宿主：清单 v1、ABI 门禁、装载、注册表、诊断
    ui/            无 useEffect 原语与通用组件
    shell/         布局壳：三区与左栏、桌面三栏、全局通知条、整页与单独打开、窄屏覆层、两层页签宿主、错误边界、三档自由度
    views/<区>/     业务视图（登记区，第 9 节）
    i18n/          中英强类型词表的公共部分（各区词条放各区目录）
  report-kit/      报告组件源码（第 10 节）
  static/          原样复制的静态资源
  test/            Vitest：镜像 src/ 与 report-kit/ 的结构；lint/ 放门禁正反例；support/ 放测试替身
  e2e/             真二进制走查脚本（CDP 驱动）
```

- 测试只在 `web/test/` 与 `web/e2e/`；`src/`、`report-kit/` 里零测试代码与测试钩子。
- **依赖方向**（ESLint `no-restricted-imports` 按目录锁死）：`platform` 只依赖 `domain` 的端口类型；`domain` 只依赖 `zod`、`@tanstack/query-core`、`zustand/vanilla`；`runtime` 依赖 `domain`、`sdk`；`sdk` 依赖 `react`、`domain` 的类型与 `runtime` 的绑定；`i18n` 依赖 `runtime`、`react`；`runtime` 与 `shell` 可用 `flexlayout-react`（页签宿主的 `Model` 在 Runtime 上）；`ui` 依赖 `sdk`、`runtime`、`i18n`；`shell`、`plugins` 依赖 `ui`、`sdk`、`runtime`、`i18n`；`views/<区>` 依赖 `ui`、`sdk`、`runtime`、`i18n`，另可用本区专用的重型第三方包（`@xyflow/react`、`@dagrejs/dagre`、`@xterm/xterm` 与它的三个插件，只在懒加载的文件里引用），不依赖别区的内部文件（跨区跳转走导航命令）。只有 `main.tsx` 引用 `platform` 的浏览器适配器。

## 3. 机械门禁

`npm --prefix web run lint` 零违规是交付门槛；规则写在 `web/eslint.config.mjs`（flat config，`typescript-eslint` 的 `recommendedTypeChecked`），覆盖 `src/`、`report-kit/`、`eslint-rules/`、`scripts/`、`test/`、`e2e/`；`linterOptions.noInlineConfig = true`（`eslint-disable` 一类就地关规则的写法被拒并按注释报错）、`reportUnusedDisableDirectives = "error"`。本地规则在 `web/eslint-rules/`（插件名 `ail`）。

| 红线 | 规则 |
| --- | --- |
| 零 `useEffect`/`useLayoutEffect`/`useInsertionEffect` | `ail/no-react-effect`（命名导入、`React.` 成员调用、命名空间导入的调用都报）加 `no-restricted-imports`；全仓生效，**白名单为 0**（对话流、五类底层原语与页签宿主已由原型证实不需要） |
| 零注释 | `ail/no-comments` 报告每一条注释；只放行两处工具链指令：`.d.ts` 里的 `/// <reference types=… />`、`/// <reference lib=… />`，与 `src/platform/` 里动态装载插件入口那一处 `/* @vite-ignore */`；CSS 由 `scripts/check-css-comments.mjs` 按 CSS 词法扫描（字符串里的 `/*` 不算）`src/`、`report-kit/`、`static/` 下全部 `.css` |
| 零直接外部 I/O | `ail/no-direct-io`：`fetch`、`XMLHttpRequest`、`WebSocket`、`EventSource`、`localStorage`、`sessionStorage`、`indexedDB`、`location`、`history`、`confirm`、`alert`、`prompt`、`open`、`navigator`、`document`、`setTimeout`、`setInterval`、`requestAnimationFrame` 作为全局标识符或 `window.`/`globalThis.`/`self.` 的成员（对象字面量的同名键不算）；只有 `src/platform/` 与 `report-kit/` 关闭本规则 |
| 零模块级可变状态 | `ail/no-module-mutable-state`：模块顶层不许 `let`/`var`；顶层 `const` 的初值不许是 `new` 表达式、未经 `as const`/`Object.freeze` 冻结的对象或数组字面量、带 `g`/`y` 标志的正则、放行清单以外的函数调用（清单：Zod Schema 链、`createContext`、`Object.freeze`、`lazy`、本仓的 `define*` 声明函数）；不许对顶层常量调用变更方法（`push`、`set`、`delete` 一类）；另以 `no-restricted-imports` 禁 `zustand` 的 `create`（只许 `zustand/vanilla` 的 `createStore` 在 Runtime 工厂内调用） |
| React 反模式 | `react/no-unstable-nested-components`（`allowAsProps: false`）、`react/no-array-index-key`、`react/jsx-key`、`react/no-danger`、`react-hooks/rules-of-hooks` |
| 类型与异步 | `@typescript-eslint/no-explicit-any`、`no-unsafe-*`、`no-floating-promises`、`no-misused-promises`（`checksVoidReturn` 全开）、`unbound-method`、`no-non-null-assertion` |
| 分层 | 第 2 节的依赖方向，`no-restricted-imports` 按目录配置 |
| 开源纯净 | `scripts/check-purity.mjs` 扫 `web/` 下全部源码、测试、夹具、脚本与静态资源（不含 `node_modules/`、`dist/`、锁文件）和 `spec/contracts/`：IPv4 字面量只许回环段、`0.0.0.0` 与 RFC 5737 示例段（`192.0.2.0/24`、`198.51.100.0/24`、`203.0.113.0/24`）；绝对路径（`/home/<名>`、`/Users/<名>` 与前面不是字母的盘符路径 `X:\`、`X:/`）只许落在占位用户目录 `/home/user`、`/Users/user`、`C:\Users\user` 之下；命中即报文件、行与原文。个人机器名靠评审（第 13 节） |

- 门禁本身有测试：`web/test/lint/` 每条规则至少一个必须报错的反例与一个必须通过的正例（含上面的放行项与同名键之类的易误报写法），由 Vitest 经 ESLint 的 Node API 逐个跑，断言反例报出预期的规则名、正例零违规；CSS 与纯净两个脚本同样有正反例。
- Store 与端口的成员一律写成只读函数属性（`readonly subscribe: (listener: () => void) => () => void`），不用方法简写：既过 `unbound-method`，也能直接交给 `useSyncExternalStore`。

## 4. 状态归属（上游 doctrine §6 的落地）

| 象限 | 承接 | 本仓的数据 |
| --- | --- | --- |
| ① 领域运行态 | TanStack Query（`DeskClient` + 失效表） | 看板、Goal 详情与 DAG、Workflow、会话元数据、报告、事件、作业、Client 与切换、Journal、项目、Catalog、主仓、文档、终端列表；观测（`/api/telemetry/*`）按需查询，不进推送失效 |
| ② 配置与偏好 | TanStack Query + `DeskState`/`/api/cfg/*`，`if_version` 乐观锁 | `cfg.db` 三张配置表；`DeskState` 命名空间见第 6 节「偏好」 |
| ③ 实时与瞬态 | `zustand/vanilla` `createStore` 实例，挂在 `DeskRuntime` 上 | `/api/live` 连接态；对话流（持久 `blocks` + 在途 `delta`）；交互流窗口；中栏两层页签的布局、各类的对象、最近列表与「新」标记、会话子页签与钉住，整页与窄屏当前屏，展开折叠、弹窗表单、DAG 折叠态；UIPlugin 诊断 |
| ④ 本地暂存 | `zustand/vanilla` + `Platform.storage` + Zod | 未发送的输入草稿（会话输入框、Router 消息框、看板快捷回复、报告回复抽屉）；报告组件自己的作答与反馈草稿（第 10 节）。不做对话的本地加速缓存 |

- `readonly` 面：根 Runtime 以只读模式创建；不发 `/api/state/*`、`/api/cfg/*` 请求，偏好取内置缺省；写命令不存在于只读 Runtime（调用即 Fail-Fast）；写控件经 `<ControlOnly>` 包裹，只读面物理不渲染；不挂载终端入口。

## 5. 失效模型

- `QueryClient` 由 `domain` 的工厂显式创建、挂在 Runtime 上：`staleTime: Infinity`、`refetchOnWindowFocus: false`、`refetchOnReconnect: false`、`refetchInterval: false`、`retry: false`。推送驱动的查询带 `meta.push = true`。
- 收到 `changed{kind, id}`：按 `spec/contracts/web/invalidation.yaml` 的表失效对应的查询键；表覆盖 `spec/contracts/api/live.yaml` 的全部种类，测试逐条读入。
- **合批**：`changed` 不立即失效，先按失效表换成查询键并入待失效集合（按键去重）；集合从空变非空时经 `Platform.timers.setTimeout` 开一个 50 ms 的窗口（从第一条算起，后来的不顺延），到点一次性失效集合里的键（保持 TanStack 缺省的 `cancelRefetch: true`：窗口之前已在途的请求作废重发，保证不丢失效）；活跃查询各重取一次，不活跃的只标记过期、下次挂载时重取。批量写（如终止 Goal）连发的多条 `changed` 因此每个查询只重取一次；50 ms 远低于可感知的延迟。
- 收到 `hello`：推送查询在第一条 `hello` 到达后才发（Runtime 先连 `/api/live`，不留「先取后订」的空窗），第一条不失效；之后每一条（重连）取消合批窗口、清空待失效集合并立即失效全部 `meta.push = true` 的查询，对话流按第 6 节「对话流」续订。
- 正确性前提是后端每条改变读模型的写路径都发对应 `changed`，由 `spec/contracts/api/live-emissions.yaml` 的后端契约测试锁死（第 11 节）。前端不轮询、不定时刷新；观测类按需查询由用户显式刷新。

## 6. 模块与接口

### `platform`：浏览器适配缝

- **藏住**：`fetch`、`WebSocket`、`localStorage`、`location`、`matchMedia`、计时器与动画帧、`document`（标题、窗口图标、`<html>` 属性、全局键盘、选区）、动态 `import()`、新窗口、重新载入、剪贴板、控制台日志。
- **接口**：`Platform`（端口类型定义在 `domain/ports.ts`）：`http(request) → Promise<HttpResponse>`；`socket(path, events) → SocketPort`（`events` 是 `{open, message, close}` 回调，建连时就注入，不留无人监听的窗口；`message` 收文本帧为 `string`、二进制帧为 `Uint8Array`（适配器设 `binaryType = "arraybuffer"`），`SocketPort.send` 收 `string` 或 `Uint8Array`；`/api/live` 只认文本帧，二进制帧按未知帧记 `live.contract_violation`）；`storage`（`get`、`set`、`remove`，配额错误原样抛出）；`hash`（`read`、`subscribe`、`write`）；`origin()`；`search()`（页面地址的查询串，第 8 节「单独打开」）；`reload()`；`media(query)`（`matches`、`subscribe`）；`timers`（`now`、`setTimeout`、`clearTimeout`、`setInterval`、`clearInterval`、`frame(callback) → cancel`）；`document`（`root()` 是 React 的挂载点，`meta(name)` 读页面的 `<meta>`（外壳构建号），`setLang`、`setTitle`、`setIcon(href | null)`（换窗口图标，`null` 回到缺省）、`setAttribute`、`onKeyDown(listener) → off`、`hasSelection()`（页面上有没有选中的文字），`insertStylesheet(href, attributes, before) → handle`：`before` 是另一个 handle 或 `null`（`<head>` 末尾），`handle.remove()` 移除，插件样式表只经它增删）；`importModule(url) → Promise<unknown>`；`openWindow(url)`；`copy(text) → Promise<void>`；`log(level, event, fields)`。浏览器适配器 `createBrowserPlatform()`；测试替身在 `web/test/support/`。

### `DeskClient`：HTTP 与边界校验

- **藏住**：路由表（每条路由声明一次：方法、路径、所在面、查询与正文的 Zod、响应的 Zod、成功状态 200/202/204）、URL 拼接、错误体解析、校验、日志。
- **接口**：`desk.call(route, input) → Promise<Response>`，类型由路由表推导。出错只有四种：`DeskError{status, code, message, details}`（JSON 错误体）；`NoRouteError{status, method, path}`（空体 404/405，即所在面没有这条路由）；`ContractError{route, issues}`（响应不合 Schema，记 `desk.contract_violation` 并显式告警，不丢弃、不强转）；`ReadonlyRejection{route}`（只读 Runtime 调写路由或 control 专属路由，不发请求）。不重试。
- **形状**：Schema 照后端的真实响应写，字段名原样（snake_case；`POST /api/tools/call` 回的 MCP 内容照 MCP 原样，如 `mimeType`），可空与缺席分开写；时间是 UTC 毫秒，`DeskState` 的 `updated_us` 是微秒。

### `LiveClient`：`/api/live`

- **藏住**：连接、`hello`/`ping`、45 秒无消息断开重连（退避 1、2、4… 秒，上限 30 秒，记 `live.reconnect`）、帧校验、`watch_id` 分配、`changed` 与 `interaction` 分发。
- **接口**：`connection` Store（`{status: "connecting" | "open" | "closed", accessMode, shellBuild, epoch}`，每条 `hello` 使 `epoch` 加 1）；`onChanged(listener)`；`onInteraction(listener)`；`watch(sessionId, afterSeq, sink) → unwatch`。未知帧类型或不合 Schema 的帧：记 `live.contract_violation` 并在外壳显示告警，连接保持。
- **新版本提示**：`/api/ui/plugins` 的 `shell_build`（生效外壳，热更或切换后经 `changed{ui}` 重取）与页面 `<meta name="ail-shell-build">` 不同即在全局通知条提示「有新版本」并给「刷新」（第 8 节）；`hello.shell_build` 照发、只是连接时的快照。

### `DeskState` 与偏好

- **接口**：`defineDeskState({namespace, object, key, schema, initial})` 返回句柄；`useDeskState(handle) → {status: "loading"} | {status: "error", error} | {status: "ready", value, version}`；`saveDeskState(handle, value, ifVersion) → Promise<{ok: true, version} | {ok: false, conflict: {value, version}}>`，`409 STATE_CONFLICT` 不覆盖、显示冲突与服务端最新值、由用户确认后重提。缺键按 `initial`；读回的非空值不合 Schema 是 `ContractError`。读走整批 `GET /api/state/{namespace}?objects=`，按 `changed{desk_state, "<ns>/<obj>/<key>"}` 精准失效。
- **偏好**（命名空间与键是工作台对 `cfg.db` 的数据格式，每个键一个 Zod Schema）：
  - `shell` / `global`：`language`（`"zh" | "en"`，缺省 `"zh"`）、`theme`（`"default"` 或 `"<插件 id>/<主题 id>"`，缺省 `"default"`；指向的主题不在或不兼容时用缺省并在配置页显示原因）、`time`（`{zone: string | null, date_format: string}`：`zone` 是 IANA 时区名，`null` 跟随浏览器；`date_format` 是日期格式串，记号与缺省 `yy-MM-dd_HH:mm` 照 `v0.1.1-rc`，只用在 `v0.1.1-rc` 用它的地方；其余位置的短日期、完整时间与时长照 `v0.1.1-rc` 同一处的固定格式，时区一律跟 `zone`）、`message_fold`（`{received, sent}`，正整数，长消息超过这么多行默认折起，方向以 Agent 为准，缺省 `{received: 10, sent: 20}`）、`chat_tabs`（会话子页签上限，整数 ≥ 2，缺省 4）、`composer_items`（输入卡底栏的项目与顺序 `[{id, visible}]`，`id` 恰好是 `model`、`thinking`、`speed`、`cwd`、`role`、`host`、`id` 各一次，缺省按此序全显示）、`fold`（各类 ChatBlock 与工具块的默认折叠）、`model_alias`（`{[model]: alias}`）、`harness_alias`（`{[harness]: alias}`；两种别名的缺省表照 `v0.1.1-rc`；页面上写别名的地方悬停看原始 id，同 `v0.1.1-rc`）、`recent_folders`（`{[client]: string[]}`，新建会话与新建终端最近用过的目录，每个 Client 最多 8 条、新的在前）。
  - `shell` / `layout`：`columns`（`{left: {width, open}, right: {width, open}}`，宽是 CSS 像素，缺省照 `v0.1.1-rc`）、`right_tab`（右栏当前页签的 id，缺省 `board`；指向的页签不在时（只读面的 Script、Bash，没装上的插件槽位）显示看板）。
  - `shell` / `board`：`archived_goals`（收纳的 `goal_id[]`，上游 `E06`「归档仅为 UI 收纳」）。
  - `shell-clients` / `<client 名>`：`harness_enabled`（`{[harness]: boolean}`，缺键为开）。
  - `plugin-<插件 id>`：插件自己的持久配置，由插件声明 Schema（第 7 节 SDK）。
- **隐式写入**（拖宽、收起、切右栏页签、记最近目录）遇 `409 STATE_CONFLICT` 不弹确认：放弃这次写入、以服务端值为准（它已随推送回流），记 `desk_state.conflict`；配置页的显式保存照上面的冲突流程。`readonly` 面偏好取缺省、从不写，拖宽、收起与切页签只在内存里生效。

### `Drafts`：本地草稿

- `createStore` 实例，经 `Platform.storage` 持久在键 `ail.drafts.v1`，读入经 Zod；条目按目标（`session:<id>`、`router`、`workflow:<id>`（看板与 Goal 详情卡片的快捷回复）、`report:<id>:<version>`（报告页签的回复抽屉））存未发送文本，上限 200 条，超出按最久未改淘汰。发送成功即删。

### `Transcript`：对话流

- **藏住**：单个会话的持久 `blocks` 与在途 `delta`（上游 doctrine §6 的交接规则），分页与续订。
- **接口**：`openTranscript(sessionId) → TranscriptHandle`（引用计数，最后一个使用者释放时退订）；`handle.store`（`{status, blocks, firstSeq, lastSeq, hasOlder, deltas}`，`blocks` 按 `seq` 升序）；`handle.loadOlder()`。
- **规则**：第一个使用者订阅时取尾页（`GET /api/sessions/{id}/blocks?tail=true`）再 `watch(after_seq = lastSeq)`，最后一个使用者退订时中止在途请求并 `unwatch`（React `StrictMode` 的双挂载下活跃订阅仍只有 1 条）；上翻按 `before_seq = firstSeq` 取更早的页；`blocks` 帧必须从 `lastSeq + 1` 连续，否则记 `transcript.gap`（会话、期望与收到的 `seq`），对话流停止更新并显示告警与「重新载入」，不自动补洞；`delta` 按 `turn_id` 合并，每个片段带单调递增的 `id`（作渲染 `key`），收到携带该轮 `turn_id` 的落盘 `blocks` 或该轮闭合即原子清空该轮 `delta`，已闭合的轮次记进有界集合（256 条）以挡住迟到的 `delta`；重连（`epoch` 变）清空全部 `delta`、以 `lastSeq` 续订；`caught_up.seq < lastSeq` 时丢弃全部、按打开流程重来（有界地「从头重拉」）。
- **渲染**：`<TranscriptList key={sessionId}>` 切会话即重建子树（折叠态、虚拟器与滚动位置随之清空）；`@tanstack/react-virtual` 用 `anchorTo: "end"` 与 `followOnAppend: "auto"`，行挂 `measureElement` 自动重测；`ui` 原语 `ScrollAnchor` 经 `ref` 清理回调绑定滚动与内容区 `ResizeObserver`，暴露 `pinnedToBottom`，补齐「在途 `delta` 被等长的落盘块原位替换后变高」时的贴底（虚拟器自带的跟随不覆盖这一情形）；用户上翻后新内容不打扰、显示「回到最新」；单块正文超过 20 KB 默认折叠，展开后按纯文本显示。

### 终端 io

- **藏住**：`/api/terminals/{id}/io` 的连接、控制帧校验与字节收发（消息集照 `routes.yaml`）。
- **接口**：`openTerminal(terminalId, sink) → {input(bytes), resize(cols, rows), close()}`，只在 `control` Runtime 上有；`sink` 收 `bytes(Uint8Array)` 与状态（`connecting`、`replaying`、`live`、`replaced`、`exited` 带 `code`、`error` 带 `code` 与 `message`、`closed`，另记是否收到过 `skipped`）。
- **规则**：经 `Platform.socket` 连接；文本帧按 `t` 判别、经 Zod 校验（`replayed`、`skipped`、`replaced`、`exited`、`error`），不合即 `ContractError`，记 `terminal.contract_violation` 并在页签显示；二进制帧原样交给 `sink.bytes`；页面输入按 UTF-8 编成二进制帧发出（xterm 的二进制输入原样发），尺寸变化发 `{t: "resize", cols, rows}`（同一连接内去重，回放中也发）；只在 `live` 收输入：回放中 xterm 会自动应答历史里的终端查询，发出去就落进 shell，所以别的状态调 `input` 即抛错，视图在非 `live` 时关掉 xterm 的输入；不自动重连：`replaced`、`exited`、`error` 之后 Desk 关闭连接，意外断开显示「已断开」，都由用户点「重新连接」（`replaced` 时即接管回来）。

### 作业日志

- **藏住**：`/api/jobs/{id}/log` 按字节偏移的单向读、拼页与续取。
- **接口**：`openJobLog(jobId) → JobLogHandle`（引用计数的句柄，与 `Transcript` 同一做法）：`handle.store`（`{status, error, lines, open, first, start, end, olderLoading, olderError}`，`start`/`end` 是已读区间的字节偏移）、`handle.loadOlder()`；视图经 `runtime` 的 `useJobLog` 取用。
- **规则**：首页不带 `offset` 取尾部；续取挂在一个查询键上，`jobs` 通知按失效表失效它（重连时随推送查询一起失效），查询函数从已读到的 `end` 往后读，不另设订阅与轮询。后端只能往后读，上翻时从 `start − 16 KiB` 处先以 `limit=1` 探出第一个行界（`next_offset` 是精确字节位），再从行界读到 `start`，越过 `start` 的部分按 UTF-8 字节切掉，切下的文字必须与已有的开头逐字相同，否则以 `role="alert"` 报「对不上」、不拼；窗口里没有完整行时窗口加倍。日志按 UTF-8 拼，切点落在非 UTF-8 字节上时报错，不猜。

### `World` 与交互流（`@ail/ui-sdk` 的两条读通道）

- **`WorldStore`**：由 Query 观察者组成不可变快照（结构共享）：`clients`（`/api/clients`）、`goals`（`/api/goals`）、`goalDetails`（未结束的与正在查看的 Goal 各一份 `/api/goals/{id}`）、`workflows` 与 `edges`（从 `goalDetails` 展开）、`sessions`（`/api/sessions`）、`events`（`/api/events` 的 Router 队列窗口）、`reports`（`/api/reports` 紧凑列表）、`jobs`（`/api/jobs?active=true`）、`connection`。`focusGoal(id) → release` 让一个已结束的 Goal 的详情进出快照。
- **`InteractionStream`**：`/api/live` 的 `interaction` 帧经校验进一个最近 200 条的窗口（只在内存、只推不存）；重连时窗口里插入一条 `resync` 标记，不补发断线期间的交互。
- **边界**：交互流只作视觉与互动信号（动效、提示、「谁刚做了什么」），不进 `WorldSnapshot`、不驱动失效、不参与任何业务派生；业务状态的唯一来源是 HTTP 读模型（经 `changed` 失效重取）。交互帧丢失、乱序或断线缺口只影响信号，不影响正确性（F.5：丢弃全部交互帧时快照与派生态不变）。
- 派生（不进快照、在 Selector 里算）：报告角标（按 `workflow_id × kind`、自由会话按 `session_id × kind` 索引）、Workflow 的 `Live` 会话与人工接管态、按钮使能、Router 会话（`owner = server`）与队列、DAG 的四类边与完结分支折叠。

### 命令

- **`DeskCommands`**（工作台内部）：每条写路由一个类型化函数，入参经 Zod，回执经 Zod；不做乐观更新，结果经 `/api/live` 回流；出错原样交给调用方，界面以 `role="alert"` 显示码与原文。只读 Runtime 没有这个对象。
- **`Navigation`**（SDK 公开）：`openView(target)` 打开目标（落到它的中栏类页签或整页），落到外壳的路由 Store 与 `#view=` 深链；目标的类型、校验、页签身份与深链格式见第 7 节「导航目标与 `#view=`」。聚焦一个实体就是打开它所在的视图（Workflow 是带 `workflow_id` 的 Goal 页签），不另设 `focus`。

### `ui` 原语（任何业务视图之前交付）

- 五类底层原语都是「纯 TS Store（`subscribe`/`getSnapshot`，按订阅者引用计数启停）+ `useSyncExternalStore`」或 React 19 `ref` 清理回调，Store 由 Runtime 用 `Platform` 端口创建：
  - `useClock(granularity)`：共享页面时钟（相对时间、`wake_at` 倒计时、额度冷却），每种粒度一个 Store，无订阅者时停表。
  - `useMediaQuery(query)`：窄屏断点（`(max-width: 1023px)`）与 `prefers-reduced-motion`。
  - `useRoute()` 与 `navigate(target)`：`#view=` 深链的 Store，编解码与页签身份是 `domain` 里的纯函数（第 7 节「导航目标与 `#view=`」）；解析结果按值缓存，同一 hash 返回同一对象。
  - `mountRef(mount)`：把「挂载返回清理函数」包成 `ref` 回调（xterm、`ResizeObserver`、自动聚焦、滚动锚定）；尺寸为 0 时不做适配。
  - 宿主全局属性：`<html lang>`、`data-theme`、`document.title`、窗口图标与全局快捷键由 `DeskRuntime` 订阅偏好与路由在 React 之外经 `Platform.document` 写入，不进组件。
- 浮层：`Dialog`、`Popover`、`DropdownMenu`、`Select`、`Tooltip` 的 Radix 封装与 `ConfirmDialog`（替代 `confirm`）；按钮、表单、表格、折叠块直接写原生标签。
- `VirtualList`（只用于对话流与作业长日志）、`Markdown`、`CodeBlock`、`DiffView`、`RelativeTime`、`ErrorAlert`。

### `i18n`

- 中英两份词表，英文表以 `satisfies` 对齐中文表的键；公共词条（含 Goal 与 Workflow 的状态词）在 `i18n/`，`useI18n()` 取当前语言的 `t`；各区词条放本区 `words.ts`，经 `defineWords(zh, en)` 定义（两表同键由类型保证）、`useWords(table)` 取用；插件面板标题一类双语文本经 `defineLocalText` 从词表取。

## 7. `@ail/ui-sdk` 与 UIPlugin v1

### SDK v1 的公开面

```ts
export const HOST_API_VERSION = "1.1.0";
export type AccessMode = "control" | "readonly";
export type Viewport = "desktop" | "narrow";
export interface Connection { readonly status: "connecting" | "open" | "closed"; readonly accessMode: AccessMode | null; readonly shellBuild: string | null; readonly epoch: number }
export interface WorldSnapshot {
  readonly connection: Connection;
  readonly clients: readonly Client[];
  readonly goals: readonly Goal[];
  readonly goalDetails: Readonly<Record<string, GoalDetail>>;
  readonly workflows: readonly Workflow[];
  readonly edges: readonly WorkflowEdge[];
  readonly sessions: readonly Session[];
  readonly events: readonly QueueEvent[];
  readonly reports: readonly ReportSummary[];
  readonly jobs: readonly Job[];
}
export type EntityRef =
  | { readonly kind: "human" } | { readonly kind: "desk" }
  | { readonly kind: "router"; readonly session_id: string }
  | { readonly kind: "workflow"; readonly id: string } | { readonly kind: "session"; readonly id: string }
  | { readonly kind: "job"; readonly id: string } | { readonly kind: "resource"; readonly key: string; readonly client: string }
  | { readonly kind: "client"; readonly name: string } | { readonly kind: "project"; readonly name: string }
  | { readonly kind: "plugin"; readonly id: string };
export interface DomainInteraction { readonly seq: number; readonly at: number; readonly kind: InteractionKind; readonly from: EntityRef; readonly to: EntityRef; readonly goal_id: string | null; readonly detail: Readonly<Record<string, string | number | boolean | null>> }
export type InteractionWindow = readonly (DomainInteraction | { readonly kind: "resync"; readonly epoch: number })[];
export type ViewTarget =
  | { readonly view: "goal"; readonly goal_id: string; readonly workflow_id?: string }
  | { readonly view: "session"; readonly session_id: string }
  | { readonly view: "report"; readonly report_id: string; readonly version?: number }
  | { readonly view: "job"; readonly job_id: string }
  | { readonly view: "terminal"; readonly terminal_id: string }
  | { readonly view: "config" } | { readonly view: "journal" } | { readonly view: "telemetry" }
  | { readonly view: "plugin"; readonly plugin_id: string; readonly view_id: string };
export interface Navigation { readonly openView: (target: ViewTarget) => void }
export type WriteCommands = Readonly<Record<never, never>>;
export interface Commands { readonly navigation: Navigation; readonly write: WriteCommands }
export interface SdkError { readonly code: string; readonly message: string }
export interface SchemaLike<T> { readonly parse: (value: unknown) => T }
export type PluginStateSaved<T> = { readonly ok: true } | { readonly ok: false; readonly conflict: T };
export type PluginStateValue<T> =
  | { readonly status: "loading" }
  | { readonly status: "error"; readonly error: SdkError }
  | { readonly status: "ready"; readonly value: T; readonly save: ((value: T) => Promise<PluginStateSaved<T>>) | null };
export interface ThreeScreenProps { readonly left: ReactNode; readonly center: ReactNode; readonly right: ReactNode }
export function useWorld<T>(selector: (world: WorldSnapshot) => T): T;
export function useInteractions<T>(selector: (window: InteractionWindow) => T): T;
export function useCommands(): Commands;
export function useAccessMode(): AccessMode;
export function useViewport(): Viewport;
export function usePluginState<T>(key: string, schema: SchemaLike<T>, initial: T): PluginStateValue<T>;
export function LeftRegion(): JSX.Element; export function CenterRegion(): JSX.Element; export function RightRegion(): JSX.Element;
export function ThreeScreen(props: ThreeScreenProps): JSX.Element;
export function PluginErrorBoundary(props: { pluginId: string; surface: string; children: ReactNode }): JSX.Element;
```

- 实体类型（`Client`、`Goal`、`GoalDetail`、`Workflow`、`WorkflowEdge`、`Session`、`QueueEvent`、`ReportSummary`、`Job`）是 `domain` 里对应响应 Schema 的推导类型，1:1 暴露后端字段，零转译。`InteractionKind` 是 `spec/contracts/api/live.yaml` 的 `interaction_kinds` 全集。
- `useWorld`、`useInteractions` 的 `selector` 须是纯函数，结果按 `Object.is` 比较决定是否重渲染；快照结构共享，没变的实体保持同一引用。
- `useInteractions` 的窗口只作信号（第 6 节「边界」）：插件不得据它推断或改写业务状态，业务数据一律经 `useWorld` 取。
- **写命名空间**：`Commands.write` 是类型上预留的受控写命令命名空间（上游 plugin-boundary §3）。v1 里它在两面都是空的冻结对象（`Object.freeze({})`），没有任何成员；以后的写命令作为它的成员在同一 `CommandBus` 上增量加入（SDK 的 MINOR 升级，插件用 `hostApiVersion` 声明所需版本），`readonly` 面上这些成员物理不存在（INV22）。插件不得自拼 HTTP 写请求。
- **导航目标与 `#view=`**（`openView` 与外壳内部的 `navigate` 共用一套；用例见 `spec/contracts/web/navigation.yaml`）：
  - **落位**：`goal` 与 `journal` 落 `Goal` 类（`journal` 是这一类的 Journal 视图；`goal` 的 `workflow_id` 可缺，给了就选中这个 Workflow）；`session` 落会话类，类里每个会话一个子页签；`report` 由报告自己的 `kind` 落 `R`（`review`）或 `P`（`presentation`）类（`version` 可缺、缺即跟随最新版本，给了是正整数）；`terminal` 落 `Bash` 类；`job` 落按需出现的作业类；`plugin` 每个（`plugin_id`、`view_id`）一类（`view_id` 是清单 `contributes.views[].id`）；`config` 与 `telemetry` 是整页（第 8 节）。各 id 是非空字符串，导航不检查它的格式。`report` 的类要报告的 `kind`：先查 `WorldSnapshot.reports`，没有就取报告详情，取不到即在中栏以 `role="alert"` 显示码与原文、不猜；除此之外导航不发请求。
  - **身份**：每类同一时刻显示一个对象。主键（`goal_id`、`report_id`、`terminal_id`、`job_id`；`journal`、`config`、`telemetry` 与每个插件视图各只一个）相同即同一个对象：只激活，并按新目标更新选中项（`workflow_id`、`version`），不重挂；同类不同对象即在同一个类页签里换内容、整体重挂（组件状态不保留）。会话类不同：不同的 `session_id` 是同一类里的不同子页签，彼此不重挂；同一 `session_id` 只激活它的子页签。
  - **校验**：`openView` 先用与 `ViewTarget` 同形的严格 Schema 校验（插件是 JS，类型挡不住）：未知 `view`、缺必填、多字段、空串、`version` 不是正整数即抛 `TypeError`，不开页签、不改 hash。形状合法而目标不可用的照样落位，由内容以 `role="alert"` 显示原因：实体不存在显示读接口的错误码与原文；插件视图未登记显示该插件的诊断（阶段与码）或「未列出」，插件之后装上即渲染；`readonly` 面打开 `terminal`，按需出现的 `Bash` 类只显示「只读面不提供终端」。
  - **深链**：`#view=<view>&<字段>=<值>…`，按 `URLSearchParams` 编码，键名即 `ViewTarget` 的字段名，`view` 在前、其余按上面类型里的声明顺序，可缺字段缺席即不写；同一目标总是同一串。外壳在前台的目标变化时（换前台的类页签或会话子页签、类里换对象或选中项、进出整页）经 `Platform.hash.write` 以替换方式写入（不产生历史记录；前台的类在空态时写空）；hash 被外部改变（地址栏、页内链接、前进后退）即按同一规则打开目标；hash 为空（或只有 `#`）时显示桌面的缺省（会话类的新建会话页）。非空而解析不出合法目标的（无 `view`、重复键、未知键、校验不合）不落位，中栏显示「无法打开的链接」与 hash 原文，记 `navigation.invalid_target`。
  - **兼容边界**：深链格式属 SDK v1 的公开面，同一 MAJOR 内只增不改（新增 `view` 种类或可缺字段，随 SDK 的 MINOR 升级；1.1.0 新增 `telemetry`）；外壳只认本版本的格式，不认旧工作台的 hash；较新外壳生成、较旧外壳不认得的链接按解析失败处理。单独打开的 `?solo`、`?panel=` 是外壳自己的地址形式（第 8 节），不属 SDK。
- **`usePluginState(key, schema, initial)`**：
  - 存储在 `DeskState` 的命名空间 `plugin-<插件 id>`、对象 `global`、键 `key`；`key` 照 `DeskState` 的名字规则（字母、数字与 `.`、`_`、`:`、`-`，不是 `.` 或 `..`，≤ 128 字符），不合即抛 `TypeError`。插件 id 取自外壳挂载这个插件的挂载点（插件视图、槽位、主题 `Root`），不随公开的 `PluginErrorBoundary` 改变；在任何插件挂载点以外调用即抛错。
  - 读：键不在时 `ready` 且 `value` 为 `initial`；读回的值经 `schema.parse`，抛错即 `error`（`code` 为 `CONTRACT_VIOLATION`，`message` 是原文）并记 `desk.contract_violation`；请求失败即 `error`（Desk 错误体的 `code` 与 `message`，请求没有完成时 `code` 为 `NETWORK`）。别处写入后经 `changed{desk_state}` 失效，值随之更新。
  - 写：`save(value)` 先 `schema.parse(value)`（抛错即以 `CONTRACT_VIOLATION` reject，不发请求），再以本次快照的 `version` 作 `if_version` 写入：成功为 `{ok: true}`，新值经推送回流（不做乐观更新）；`409 STATE_CONFLICT` 为 `{ok: false, conflict}`，`conflict` 是服务端当前值（经 `schema.parse`，不合即以 `CONTRACT_VIOLATION` reject；键已不在时为 `initial`），不覆盖，由插件决定是否经用户确认后重提；其余失败以 `SdkError` reject（码同上）。
  - `readonly` 面同步返回 `{status: "ready", value: initial, save: null}`，零 `/api/state/*` 请求：写入口物理不存在。
  - `schema` 是结构类型 `SchemaLike<T>`（Zod 的 Schema 满足它），SDK 的公开签名只引用 `sdk/`、`domain/model.ts`（纯类型，实体接口；`domain` 的响应 Schema 声明为 `z.ZodType<实体>` 与之对齐）与 `react` 的类型，不引用 `zod` 与 Runtime 内部。
- **三区与 `ThreeScreen`**：
  - `LeftRegion`、`CenterRegion`、`RightRegion` 是外壳的三个功能区：每个区同一时刻至多挂载一处，第二处同时挂载即抛错（所在挂载点的 `PluginErrorBoundary` 报 `PLUGIN_RENDER_CRASH`）；主题没有挂载的区，由外壳在 `Alt+1/2/3` 或区域切换按钮请求时以覆盖层打开，保证三区可达。
  - `ThreeScreen` 渲染外壳的窄屏容器（第 8 节「窄屏」：中屏常驻、左右屏是滑入的覆层，同一套横滑仲裁与 `reduced-motion`，默认中屏）；三个属性都必填，各是那一屏的内容：保留的屏传对应的区组件，换成世界画布的屏传主题自己的画布。当前屏是外壳的状态，与 `Alt+1/2/3` 和区域切换按钮共用。它不看视口宽度，何时用由主题按 `useViewport()` 定。
  - `useViewport()` 是外壳的视口档位：`(max-width: 1023px)` 为 `narrow`，否则 `desktop`，与外壳自己三栏与窄屏的切换同一断点。
- `PluginErrorBoundary` 的 `surface` 是显示用的挂载面标签（外壳用 `view:<id>`、`slot:<id>`、`theme:<id>`）；它只隔离渲染错误，插件自己可以再套。
- SDK 运行时模块导出唯一的哨兵常量 `__AIL_UI_SDK_RUNTIME__`，供构建器识别误打包。
- **类型供给**：外壳构建用 `tsc --emitDeclarationOnly`（`web/tsconfig.sdk.json`）产出类型包 `dist/static/ui-sdk/`（`package.json` 名 `@ail/ui-sdk`、版本取 `HOST_API_VERSION`，加 `.d.ts`），经 `/plugins/shell/static/ui-sdk/` 离线取用；插件仓把它存进自己的目录，以 `file:` 写进 `devDependencies`，`peerDependencies` 声明 `@ail/ui-sdk`、`react`、`react-dom`。

### 插件包与清单（`manifest.json` v1）

- **包**：根上是 `manifest.json` 与构建产物（入口 ES 模块、它动态引入的 chunk、CSS、图片）。上传（join 面 `PUT /ui-bundles/{plugin}`，只收主仓 Client，`X-Bundle-Sha256`、`X-Bundle-Source`）、限额（≤ 256 个文件，解包合计 ≤ 16 MiB，单文件 ≤ 8 MiB）、拒绝路径穿越与符号链接、内容寻址落盘 `ui-bundles/<id>/<构建号>/`、每插件保留最近 5 个构建都照旧；构建号的算法与外壳相同（逐文件相对路径与内容按路径排序算 SHA-256，取前 12 个十六进制字符）。
- **清单**（Desk 上传时与外壳装载时按同一份规则各校验一次；每一层都拒收不认得的字段）：

```json
{
  "schemaVersion": 1,
  "id": "amber",
  "name": "Amber",
  "version": "1.2.0",
  "hostApiVersion": "^1.0.0",
  "entry": "entry.js",
  "styles": ["style.css"],
  "contributes": {
    "views": [{ "id": "main", "title": { "zh": "主视图", "en": "Main" } }],
    "themes": [{ "id": "amber", "label": { "zh": "琥珀", "en": "Amber" }, "layout": "skin", "stylesheet": "theme.css" }],
    "shellSlots": [{ "id": "stats", "slot": "right.panel", "title": { "zh": "统计", "en": "Stats" } }]
  },
  "files": { "entry.js": { "sha256": "<64 位十六进制>", "bytes": 3851 } }
}
```

| 字段 | 规则 |
| --- | --- |
| `schemaVersion` | 等于 `1` |
| `id` | `^[A-Za-z0-9][A-Za-z0-9_.-]*$`，≤ 64 字符，不是 `shell`，等于 URL 的 `{plugin}` |
| `name`、`version` | 非空；`version` 不含 `+` 与空白 |
| `hostApiVersion` | `^MAJOR.MINOR.PATCH` 或 `MAJOR.MINOR.PATCH`（十进制非负整数，无预发布后缀）；Desk 只校验格式、把 `MAJOR` 存进 `ui_bundles.host_api`，兼容与否只由外壳判（`^` 按 npm 语义，精确版本须相等） |
| `entry` | 包内的 `.js` 或 `.mjs` 相对路径 |
| `styles` | 可缺；包内 `.css` 相对路径，不重复 |
| `contributes` | 三个列表至少一个非空；各列表内 `id` 唯一；`title`、`label` 是 `{zh, en}`；`themes[].layout` 是 `skin`、`world` 或 `custom`，`stylesheet` 是包内 `.css`；`shellSlots[].slot` 是 `left.section` 或 `right.panel` |
| `files` | 键集恰好是包内除 `manifest.json` 外的全部文件，每项 `{sha256, bytes}` 与实际一致 |

相对路径：不以 `/` 开头，不含 `\`、空段、`.` 与 `..` 段。

- **入口**：`entry` 导出 `register(ctx)`，`ctx = {pluginId, baseUrl, hostApiVersion}`（后者是外壳的 `HOST_API_VERSION`）；返回 `{views?, themes?, shellSlots?}`：`views` 与 `shellSlots` 按清单 `id` 给组件，`layout` 为 `world`、`custom` 的主题给 `{Root}` 组件，`skin` 主题只靠样式表。返回值与清单不一一对应（缺、多、不是组件）即 `PLUGIN_CONTRACT_MISMATCH`。
- **列出**：`GET /api/ui/plugins` 答 `{plugins: [{id, build, base_url, source, stored_at, manifest}], shell_build}`，`plugins` 只含上传插件各自的生效构建，按 `id` 排序；`base_url` 是 `/plugins/<id>/<构建号>/`，`source` 是 `prebuilt` 或 `client_build`，`manifest` 原样。外壳不在列表里，生效外壳的构建号是 `shell_build`，也在 `<meta name="ail-shell-build">` 与 `hello.shell_build`。
- **取文件**：`/plugins/{plugin}/{build}/{*file}` 不可变缓存；`/plugins/{plugin}/static/{*path}` 只服务 `shell`（生效外壳，热更见 `architecture.md` 3.11）（报告组件、图标、PWA、SDK 类型包），别的 `plugin` 在三个面上都 404。
- **构建器**（`crates/ail-daemon/ui-builder/`，主仓 Client 对目录里有 `package.json` 的插件从源码构建）：
  - 源码目录的 `manifest.json` 不写 `entry`、`styles`、`files`（由构建器写），其余字段同上；源码入口固定为 `src/index.tsx`，缺即失败；主题样式表放 `public/`，原样进产物。
  - 构建器自己的依赖只有 `vite` 与 `@vitejs/plugin-react`（版本与 `web/` 相同）；插件依赖照现有做法安装（有 `package-lock.json` 用 `npm ci`，否则 `npm install`，都带 `--omit=dev`），另加 `--legacy-peer-deps`：`@ail/ui-sdk` 与 React 只作 peer，不联网解析。
  - 产出纯 ESM：`external` 恰好是 import map 的五个裸名（`react`、`react/jsx-runtime`、`react-dom`、`react-dom/client`、`@ail/ui-sdk`），入口名 `entry.js`；写回 `entry`、`styles`（产出的 CSS，排序）与 `files`。
  - 构建后扫描产物里全部 `.js`/`.mjs`，任一条命中即拒收、不上传（记 `ui.plugin_rejected`，`reason` 写明文件与命中项）：含 React 运行时特征（`__CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE`、`react-dom-client.production` 一类）；含 `__AIL_UI_SDK_RUNTIME__`；出现五个裸名以外的非相对导入，或任何 `http:`、`https:`、`//` 开头的导入。

### 外壳装载

- 逐插件隔离执行，单个失败只进诊断列表：①`manifest` 校验（Zod）→ ②`compatibility`：`hostApiVersion`（`^MAJOR.MINOR.PATCH` 或精确版本）与 `HOST_API_VERSION` 不兼容即拒载，不请求、不执行插件的任何文件 → ③`import`：经 `Platform.importModule` 导入 `base_url + entry`，裸依赖经 import map 命中外壳的唯一实例（`PLUGIN_IMPORT_FAILED`）→ ④`contract`：模块导出函数 `register`（否则 `PLUGIN_CONTRACT_MISMATCH`）→ ⑤`register`：调 `register(ctx)`（抛错即 `PLUGIN_REGISTER_THREW`），返回值与清单一一对应（否则 `PLUGIN_CONTRACT_MISMATCH`）→ ⑥`mount`：同一次 Store 更新里把视图、槽位与主题登记进外壳的表，并插入这个构建的插件样式。①–⑤ 任一步失败，这个构建什么都不留下：不插样式、不登记。
- **样式表的生命周期**（都是带 `data-ail-plugin="<插件 id>"` 的 `<link rel="stylesheet">`，外壳只经 `Platform.document` 增删）：
  - **插件样式**（清单 `styles`）随构建：⑥ 时按 `styles` 的顺序插入，位置在主题样式表之前（没有主题样式表时在 `<head>` 末尾）；这个构建不再生效（被新构建换掉、新构建装载失败、插件从列表消失）时移除。
  - **主题样式**（`themes[].stylesheet`）：⑥ 时只登记 URL，不插入。页面上至多一张主题样式表，就是生效主题的那张，总在 `<head>` 末尾。生效主题由偏好 `theme` 定：`"default"`，或指向的插件还没到 ⑥、不在列表、没声明这个主题时，没有主题样式表（官方缺省），后几种在配置页的「插件」分区显示原因；`readonly` 面偏好取内置缺省，所以从不插主题样式。
  - 生效的主题样式表的 URL 变化时（换主题、主题所在插件换构建、主题不再可用），同一次 DOM 更新里先插入新的、再移除旧的；`world`、`custom` 主题的 `Root` 同时换成新的组件。一次更新里两类都要换时（换构建），先换插件样式（先插新、后删旧），再换主题样式。
- **换构建**：收到 `changed{ui}` 重读 `/api/ui/plugins`；插件的状态只由列表里的生效构建决定。构建号变了即对新构建从 ① 重跑，期间旧构建照常生效：新构建到 ⑥ 时，同一次更新里换掉旧构建的登记与插件样式，已打开的插件页签、槽位与主题挂载点改渲染新构建的组件（组件状态不保留；旧构建的 ES 模块留在内存直到刷新）；新构建在 ①–⑤ 失败时，旧构建的登记与样式一并撤下，诊断记新构建的失败，挂着它的页签显示该诊断。插件从列表消失即撤下。
- 每个插件视图、槽位与主题挂载点包一层 `PluginErrorBoundary`（插件 id + 挂载面），崩溃只在该区域显示归属、阶段（`render`）与原文，外壳与其他页签照常。
- 诊断列表在配置页可见：插件 id、构建号、阶段、码（`PLUGIN_MANIFEST_INVALID`、`PLUGIN_HOST_API_INCOMPATIBLE`、`PLUGIN_IMPORT_FAILED`、`PLUGIN_CONTRACT_MISMATCH`、`PLUGIN_REGISTER_THREW`、`PLUGIN_RENDER_CRASH`）与原文。

## 8. 布局壳层

经典工作台：外观、视觉细节、三栏结构与交互以 `v0.1.1-rc` 的实际运行为基准（用户定），在本文的架构上重新实现，不搬旧代码与旧兼容胶水。外观对照（第 13 节）里与 `v0.1.1-rc` 的差异只许是两类：本节「保留的新做法」「不还原」「按定义显示」各清单列出的；第 9 节各视图写明、而 `v0.1.1-rc` 没有的功能（用户在新功能落位里确认保留的）带来的差异，这些功能本身的外观照本节视觉基线。

### 三区与视觉基线

- **三区**（上游 plugin-boundary §2）：`left` 待办快览；`center` 按类页签；`right` 单选页签。三区是可嵌入组件，样式只走 Skin Token。与上游区清单的出入（用户定）：配置入口是中栏类页签行末的齿轮，配置整页显示；Client 管理在配置页「机器」分区；会话列表在会话类的新建会话页；Reports 即右栏「召回」；观测没有界面入口，只经 `#view=telemetry` 整页打开。
- **视觉基线**：
  - 根字号 13px、行高 1.5；字体族与 `--desk-*` 色板照旧。
  - 层次用低对比色块（`--desk-sunken`、`--desk-paper`）加 1px 浅线分割；只有浮起的元素（输入卡、选机器卡、看板的树、浮层）用白色圆角卡片。
  - 控件统一定制：按钮（圆角、轻描边，主按钮陶土色实心）、`select`，不露浏览器原生的灰按钮。细滚动条（`scrollbar-width: thin`）照 `v0.1.1-rc` 只设在外壳的滚动容器上：左栏列表、右栏内容、中栏框体、页签本身，以及 `v0.1.1-rc` 单独设过的地方（如 Goal 地图）。里层的滚动区（如对话流与输入卡）用缺省宽度。
  - 顶栏：三栏的头两行跨栏对齐，每行 36px，1px 分割线三栏贯通。第 1 行 `--desk-sunken` 底：左栏品牌、五色计数与连接点，中栏类页签、齿轮与左右栏开关，右栏单选页签与 `↗`；第 2 行 `--desk-paper` 底：中栏当前类的控制条，右栏当前页签的一行说明；左栏只有第 1 行，下面直接是列表。
  - 高频小操作用锚定的圆角浮层（模型选择、终止原因、入口菜单、后台明细），只有多字段的发起 Goal 用对话框。
  - 旋转的状态环全页同相位：CSS 动画以负的 `animation-delay`（页面时钟对周期取余）对齐，不用 `Element.animate`；`reduced-motion` 下静止。
- **保留的新做法**（用户定）：
  1. 页签、分栏与最近列表只在内存里（象限 ③），刷新只按 `#view=` 恢复前台视图。
  2. 偏好存 `DeskState`，跨设备同步，`readonly` 面用缺省；不设历史加载批大小。
  3. 对话零本地缓存，按服务端分页，长对话只挂可见行。
  4. `-P` 报告页上横滑是翻页、不切屏；切屏用两角图标或报告以外的横滑。
  5. `readonly` 面零写控件，没有 `Bash`（中栏类与右栏页签）与 `Script`；`share` 面是单个版本的只读页。
  6. 主题与插件是 UIPlugin v1（视图、槽位、三档主题）与 `Alt+1/2/3`。
  7. 已答的 `-R` 冻结作答栏、顶部给已答摘要（报告组件 v1）。
  8. 新建会话页的会话表没有「第一条消息」列；会话子页签的标题照旧取首条消息。
  9. 窄屏（390 宽）第 2 行不重叠，放得下就不截断。`v0.1.1-rc` 这两处有重叠与挤压，新版的做法是：报告类的入口胶囊不盖住版本选择与「分享」，放不下时先截断入口胶囊；`Bash` 头的 Shell 名、连接状态与行列数放得下就完整显示。
- **不还原**（用户定：`v0.1.1-rc` 里本就休眠、隐藏或没有数据的）：上下文用量计、斜杠命令、对话里的工具卡与轮次用量、图片附件；报告收藏、展示报告的「×」移出与外部评审；看板卡片的 `R`/`P` 钮、汇报摘要、步骤框的作者与评审两栏、Worker 的模型与思考档；Router 来源标与派发动效、Router 重开与合同版本；配置页的旧块（角色、工作流、Router、Repo 增改、机器别名、授权、插件目录、Shell 列表、入网地址、探测、准备）。
- **按定义显示**：`v0.1.1-rc` 里恒为空的看板「待归档」与左栏「完成总结」按第 9 节的定义显示（用户在新功能落位里定了待归档的收纳钮）；窄屏的 Goal 地图（分层列表与按需全屏）与 Journal（卡片流）用新做法（同上，新功能落位里保留的能力）；Goal 的状态照本版后端给的显示（Workflow 失败即 Goal 失败，后端不改），同一份数据在两版上的 Goal 状态可以不同。

### 桌面

- 上方是全局通知条（没有通知不占位），下面三栏常驻全高。hash 为空时开屏落在会话类的新建会话页。
- **栏宽与收起**：栏间 6px 拖拽条，最小宽左 200、中 400、右 320 px；左右栏由中栏第 1 行两端的图标开关，收起即完全让出宽度、不留竖条；宽与开关存偏好 `columns`（第 6 节），松手才写。
- **全局通知条**：横贯三栏，逐条显示外壳级的提示：有新版本（`hello.shell_build` 与页面的构建号不同）带「刷新」（`Platform.reload()`）；`live.contract_violation`；外壳读不到的全局数据（偏好、Client 列表、插件列表）的码与原文；有界面插件装载失败（个数，点开配置页「插件」）。可关的条（「知道了」）只在本页关闭。
- **窗口图标与标题**：桌面用缺省图标，标题 `aiL`；单独打开的窗口与整页按视图换图标（会话、`Bash`、`Goal` 与 Goal 列表、`-R`、`-P` 各一枚，用 `static/` 里已有的 SVG）与标题（视图名加对象标题），经 `Platform.document.setIcon`、`setTitle` 写，离开即恢复。

### 左栏

- 第 1 行：衬线体 `aiL`、五色计数、连接点。连接点：首次还没连上为蓝色空心闪烁，已连为绿色实心，断线为红色实心；悬停或聚焦显示文字。
- **Workflow 的色调**（左栏、看板与 Goal 详情共用一份纯函数）：未结束且有会话不可调度（人工接管中）为 `talk`；否则 `failed`、`blocked` 为 `danger`，`waiting` 为 `warn`，`running`（收尾中除外）或它的会话有运行中的作业为 `info`，其余未结束的（`pending`、`queued`、收尾中）为 `idle`；结束的（`done`、`terminated`）不着色。
- **五色计数**（为 0 不显示，悬停显示含义）：`danger`、`info`、`warn`、`talk` 各是未结束的 Workflow 里这个色调的个数，`ok` 是「完成总结」的行数。
- 下面五个列表一屏放下（标题右侧彩色条数，为 0 不显示）：执行受阻（`danger` 的 Workflow）、直接沟通（`talk` 的）、评审报告（有待答版本的 `-R`）、展示报告（`-P`）、完成总结（待归档的 Goal，一行一个，最近结束的在前）；报告按 Goal 归组、待答在前。Workflow 行点开 `Goal` 类并选中它，悬停在栏外侧浮出它的现状一行；报告行点开 `R` 或 `P` 类，行尾气泡钮跳推送它的会话；完成总结的行点开这个 Goal。
- 左栏是外壳的，读 `WorldSnapshot` 与偏好 `archived_goals`；`left.section` 槽位在五个列表之下。

### 中栏

- **第 1 行（类页签条）**：固定类 `会话`、`R`、`P`、`Goal`、`Bash`（`readonly` 面没有固定的 `Bash`），其后每个插件视图一类（按插件列表与清单顺序），最后是按需出现的类（`作业`；`readonly` 面打开终端目标时的 `Bash`；从未列出的插件视图被深链打开时的那一类）；只有按需出现的类可关。行末是齿轮（打开配置整页）与左右栏开关。类页签不能改名，可以拖成并排或最大化，不浮出窗口。
- **一类一个对象**（第 7 节「导航目标与 `#view=`」的落位与身份）：同类换对象就在原页签里换内容。没有对象时显示本类的空态：会话类为新建会话页，`R`、`P` 为「还没有显示过报告」与待答入口，`Goal` 为 Goal 列表，`Bash` 为「从右栏 Bash 选一个终端或新建」。每类在内存里保留最近显示过的 10 项（新的在前，按对象去重）；只有 `R`、`P` 在第 2 行的入口菜单里列出它们（第 9 节），其余类的第 2 行没有入口菜单（同 `v0.1.1-rc`）。
- **「新」标记**：推送带来新内容时调 `arrive(target, {holdIfFront})`：类页签不在前台即在后台换入、不抢焦点，页签头亮「新」点；在前台且 `holdIfFront`（正显示一个待答的 `-R` 版本）即不顶掉，只把新项放进入口菜单首位并标「新」；其余直接换入。用户看到（类页签到前台、显示的就是它）即清。报告的推送跟随由外壳做：以第一个快照为基线，比对 `WorldSnapshot.reports` 各报告的最新版本，出现新版本即 `arrive`。
- **第 2 行（控制条）**：与类页签下沿开口连成一体，内容由当前类给（第 9 节），外壳不画入口菜单。右端是「↗ 单独打开」，`R`、`P` 的跳推送者会话钮排在它之后（第 9 节）。`↗` 有对象时开这个对象；没有对象时只有会话类的新建会话页与 `Goal` 类的 Goal 列表有（同 `v0.1.1-rc`），开本类的空态。会话类的第 2 行是会话子页签条。
- **会话子页签**：会话类里第二层 flexlayout（可拖拽分栏，不显示最大化按钮）；每个会话一个子页签，标题取首条用户消息（每个打开的子页签各取一次，取不到用会话 id），带状态点（出错、进行中、完成）；最多保留偏好 `chat_tabs` 个，钉住的（悬停出图钉）最多 `chat_tabs − 1` 个；多出来时淘汰最久没显示的未钉住子页签（被遮住的优先）；上限调小时先解钉最久没显示的、再按同一规则淘汰；行尾 `+`（新建会话页）与 `↗`；子页签全关即显示新建会话页。
- **整页**：配置与观测是整页，同一窗口里替换三栏，顶部「← 返回桌面」；返回即回到原样的桌面（两层布局与各类对象都在内存里），hash 写回桌面前台的目标。
- **单独打开**：`↗` 经 `Platform.openWindow` 开新窗口：中栏对象用 `?solo` 加它的 `#view=` 深链，中栏空态用 `?solo=<类 id>`（`session` 或 `goal`，hash 为空），右栏页签用 `?panel=<页签 id>`。这样的窗口只显示那一个视图（带它的第 2 行控制条）与全局通知条，站内 hash 变化照常换视图；查询串只在启动时经 `Platform.search()` 读一次；`?solo` 不带类 id 而 hash 为空即照常显示桌面；`?solo=` 的类 id 不是这两个、或 `?panel=` 的 id 不存在，即显示「无法打开的面板」与这个 id，记 `navigation.invalid_panel`。

### 右栏

- 第 1 行：单选页签 `看板`、`Router`、`召回`、`Script`、`Bash`（后两个只在 `control` 面），其后每个 `right.panel` 槽位一个页签；右端 `↗` 单独打开当前页签。第 2 行：当前页签的一行说明，右端是页签自己的小操作（看板的「+ 发起」）。
- 下方只显示当前页签，占满整列高度；没选中的保持挂载、只隐藏（状态不丢），它的浮层随隐藏关闭。当前页签存偏好 `right_tab`。

### 窄屏

- `(max-width: 1023px)`：中栏常驻全高；左右栏是从两侧滑入的全屏覆层（180 ms，`reduced-motion` 下没有过渡），由中栏第 1 行两端的图标、横滑或 `Alt+1`/`Alt+3` 打开，由 `Esc`、反向横滑或图标关闭；在覆层里打开中栏的目标（会话、Goal、报告、终端、作业等，经 `Navigation.openView` 或同等的打开动作）即关掉覆层、回到中屏，同 `v0.1.1-rc`；后台换入（「新」标记）不切屏；没有底栏。当前屏（左、中、右）是外壳的状态，与 `Alt+1/2/3` 共用。
- **横滑仲裁**：手势起点落在横向可滚动内容（代码块、表格）、`[data-interactive]`、输入控件、两层页签条、DAG 画布、终端或报告 iframe 上时不切屏（`-P` 的横滑在报告页里翻页）；页面上有选中的文字时不切屏（`Platform.document.hasSelection()`）；外壳的 `html`/`body` 设 `overscroll-behavior-x: none`，浏览器的边缘「后退」手势不触发导航。
- 中栏两层都自动最大化活动页签集（程序化 `Actions.maximizeToggle`，窄屏不显示最大化与恢复按钮），回到桌面即撤销、拓扑不变；桌面上拆到别处的类在窄屏仍能从类页签条点到。

### 键盘、三档自由度与页签宿主

- **键盘底线**：`Alt+1`/`Alt+2`/`Alt+3` 在任何档位下都打开或聚焦左/中/右区（外壳自己实现，不依赖主题）；`Esc` 关浮层与窄屏覆层；不制造焦点陷阱。
- **三档自由度**：主题的 `layout` 取 `skin`（第 1 档：只换 Skin Token，沿用官方的经典三栏与窄屏覆层）、`world`（第 2 档：主题画布接管视口，经 SDK 的 `LeftRegion`/`CenterRegion`/`RightRegion` 自由嵌入三区，窄屏用 `ThreeScreen` 落回官方窄屏或把其中一屏换成世界画布）、`custom`（第 3 档：窄屏也由主题排版）。`world` 与 `custom` 在外壳一侧相同：主题的 `Root` 在任何宽度下接管整个视口，外壳只保留键盘底线、区域切换按钮与「未挂载的区以覆盖层打开」（第 7 节「三区与 `ThreeScreen`」）；两档的差别是主题对窄屏的约定。
- **页签宿主**：中栏两层 `flexlayout-react`：外层是类页签，会话类里是会话子页签。布局、各类的对象、最近列表、「新」标记与会话子页签属象限 ③，不持久，刷新后由 `#view=` 深链恢复前台视图。用法约束（原型在 React 19 `StrictMode`、Radix 五类浮层、xyflow、xterm 与两层嵌套下实测）：
  - 两个 `Model` 都是 Runtime 上 `Workspace` 的长寿实例，从不重建；只经 `doAction(Actions.*)` 改；两层的变化合进一次投影：可见页签、每个页签的隐藏代数（`hideGen`）与 hash。会话子页签的有效可见是「外层会话类可见且它在会话层可见」：外层切走、被另一栏最大化遮住都使它的 `hideGen` 变。
  - 类页签的 `id` 是类标识（`session`、`review`、`presentation`、`goal`、`bash`、`job`、`plugin:<插件 id>/<视图 id>`），会话子页签的 `id` 是 `chat:<会话 id>`。类的对象、最近列表、「新」标记与重挂载序号在 ③ 的 Store，页签头与内容自己订阅，换对象不动 `Model`；换成另一个对象时内容以重挂载序号为 `key` 整体重挂。
  - 外层只有按需出现的类可关，`tabEnableRename`、`tabEnablePopout`、`tabEnableFloat` 为假，`tabEnableRenderOnDemand` 为真，主页签集 `enableDeleteWhenEmpty` 为假；会话层 `tabSetEnableMaximize` 为假。两层的 flexlayout 样式各自限定作用域、不互相覆盖；拖拽按层隔离。
  - `<Layout>` 用 `invalidateTabContentOnParentRender={false}`、稳定的 `factory`；`factory(node)` 在内容内侧套我们的错误边界（区域或插件），不依赖 flexlayout 自带的那层（它吞错）。flexlayout 挂在 `<Layout>` 以外的东西（溢出菜单里的页签名、拖拽预览）同样取得到 Runtime。
  - 类页签、会话子页签与右栏页签里的浮层一律经原语 `useTabOverlayState(tabId)` 派生 Radix 的 `open`：被隐藏（`hideGen` 变）即关。
  - 层级用 Skin Token 定：flexlayout 自身 ≤ 3000；窄屏覆层与区覆盖层 3500；`Popover`、`DropdownMenu`、`Select` 4100，`Dialog` 4200，`Tooltip` 4300。
  - xterm 与 xyflow 经 `mountRef` 挂载，`ResizeObserver` 只在宽高都大于 0 时适配；xyflow 的 `fitView` 在下一帧做（`Platform.timers.frame`，清理时取消），`minZoom` 0.15。
  - 插件视图类：插件装上即在固定类之后加一类、不抢焦点；换构建保留页签与位置，内容按构建号重挂；装载失败的保留页签并显示诊断；装上过的插件从列表消失即删掉它的类。
- **错误边界**：每个区、每个类页签与会话子页签、每个整页、每个插件挂载面各一层，崩溃只在本区域显示归属与原文。
- **Skin Token**：语义变量用 `--desk-*` 一套（定义在报告组件的 `kit/theme.css`，外壳与报告页共用），外壳私有的布局尺寸、终端与代码高亮变量在 `src/` 自己的样式里；组件样式用 CSS Modules。

## 9. 视图

每区一个目录 `views/<区>/`，入口 `index.ts` 导出本区的视图贡献：中栏类（类页签名、空态、第 2 行控制条、各 `view` 的内容）、整页、右栏页签；汇总处一次列全全部区（空区也在），之后各区只改自己的目录（含本区词条、样式、`web/test/views/<区>/` 与 `web/e2e/<区>.mjs`）。左栏是外壳的（第 8 节）。外观照 `v0.1.1-rc` 同一处的实际显示（第 8 节），下表写落位、内容与数据。

| 区 | 落位与内容 | 读 | 写 |
| --- | --- | --- | --- |
| `board` | 右栏「看板」页签（缺省页签）：未结束的 Goal 各一棵树，树里是它未结束的 Workflow 卡片，树按最紧急的卡片排（`talk`、`danger`、`warn` 在前）；卡片：状态符号、标题、项目、模板、任务与触发关系、彩色胶囊加现状一行、步骤框与 Worker 行（角色、工作所在、Harness 简称（偏好 `harness_alias`）、一轮进行中的状态环、悬停看 Harness 全称与机器、点开进会话、人工接管的紫标与「交回工作流」）、Worker 下的后台药丸（命令作业与子会话，至多 3 颗、多的「+N 项」，点开就地看明细，作业带「看日志」）、运维（清除故障、重试收尾、重试交接、替换、终止（锚定浮层填原因）、跳 Goal）、展开区（提交、时间、快捷回复框，草稿 `workflow:<id>`）；下面默认折起「待归档」（已结束且没收纳的 Goal，一个一棵树，带「收纳」钮）与「已结束（近 3 天）」（未结束的 Goal 里已结束的 Workflow，与近 3 天结束且已收纳的 Goal），展开时才取详情；末尾链到 Goal 列表的「已归档」；第 2 行「+ 发起」开发起对话框：`Story`/`Epic`（项目、标题、请求）、`Playbook`（选模板，按 `input_schema` 生成表单；支持的子集：顶层 `object`，属性取 `string`（带 `enum` 即下拉）、`integer`、`number`、`boolean`，认 `required`、`default`、`description`、`title` 与顶层 `additionalProperties: false`；子集外显示「不支持的输入结构」、记日志、不能发起） | `/api/goals`、`/api/goals/{id}`、`/api/catalog`、`/api/projects`、`/api/sessions`、`/api/jobs?active=true`、偏好 `archived_goals` | `POST /api/goals`；Workflow：`send`、`terminate`、`retry-closing`、`retry-handoff`、`clear-fault`、`replace`；会话 `handback`；`archived_goals` |
| `goal` | 中栏 `Goal` 类。空态是 Goal 列表：第 2 行「Goal 列表 / Journal」切换、状态（进行中、已完成、已归档、全部）与时间窗（7、30、90 天、全部）筛选、「+ 发起」（与看板同一个对话框）；表格照 `v0.1.1-rc`，翻页。Goal 详情：第 2 行「← 组织列表」（文案照 `v0.1.1-rc`）、标题、「折起」/「展开全部」；上方是地图，引擎 `@xyflow/react` + `@dagrejs/dagre`（懒加载），外观照 `v0.1.1-rc` 的地图（探索在上、执行在下的双泳道，8 态以图标、线型、线宽与颜色双编码并有图例，等人的 `?` 标，`depends_on` 实线、`basis` 虚线，子图逐层嵌套，悬停点亮因果链），保留新做法：四类边（另有包含与 `replaces`）、同一父节点（顶层为 Goal）、同一泳道里已结束（完结或终止）的分支不少于 2 个时默认折成一个汇总节点，汇总节点留在这条泳道，泳道头的任务数含被折的（分支数与各终态计数，指向被折节点的边改接汇总节点并去重，点开展开、再点收起，折叠态属象限 ③）、节点右上角 `-R`/`-P` 角标与待答点、窄屏默认紧凑分层列表并可按需全屏图谱（锁外层横滑）；下方是这个 Goal 的全部 Workflow 卡片（与看板同款，另带模板链的静态步骤、链内会话、`fault`、`closing_state`、`verified`、报告与 `verify` 放行），点地图节点即选中（`workflow_id`）并滚到、点亮它的卡片；作用域预算（可调高）与上抛默认收起；Goal 级操作：终止、替换架构师 | `/api/goals`、`/api/goals/{id}`、`/api/workflows/{id}`、`/api/catalog` | Goal：`terminate`、`architect-replace`、`budget`；Workflow：`verify`、`send`、`terminate`、`retry-closing`、`retry-handoff`、`clear-fault`、`replace` |
| `journal` | `Goal` 类里的 Journal（`#view=journal`；Goal 列表第 2 行切换进出）：第 2 行单行过滤（Goal、项目、精确时间窗）、密排表格与单行人工补录；保留新做法：序号游标分页、新的在上、条目里的 Goal、Workflow、会话可点开、展开看 `detail`、补录的 JSON `detail` 校验；窄屏改卡片流 | `/api/journal` | `POST /api/journal` |
| `session` | 中栏会话类。会话页（子页签里，第 8 节）：整宽按轮的阅读流，每轮一节；用户消息是暖色圆角块，助手正文直接排 Markdown；思考、`context_injection`、`event_envelope` 与系统信息折成一行淡灰提示（默认折叠照偏好 `fold`）；长消息按偏好 `message_fold` 的行数折起；`context_epoch` 分隔线；`origin_kind` 小标；在途输出匀速吐字（`Intl.Segmenter` 分字，由 Runtime 上经 `Platform.timers.frame` 驱动的 Store 推进）；每轮底栏：耗时、结束原因、「复制回复」与「原文」（单轮原文）。宽 ≥ 640 px 且不少于 2 轮时左侧提纲导轨（悬停预览各轮提问，点击定位）。输入卡上方：后台药丸（子会话与作业的进行、失败、完成计数，点开浮层明细，作业带「看日志」）、归属条（工作流会话「接管对话」，接管后紫条「交回工作流」）、出错与冷却条（带「重试」）。圆角输入卡：自动增高、兼容输入法、草稿；底栏按偏好 `composer_items`（模型与 Harness 图标、思考、速度、目录、角色、机器、会话 id），模型与配置经锚定浮层选（不少于 12 项带搜索）；发送与停止合一的圆钮；状态浮层（`status`、`schedulable`、`process_alive`、`task_state`、`wake_at` 倒计时、机器集、收件箱、子调用、关闭与确认关闭失败）。空态是新建会话页：三步（选机器 → 选目录（手输路径、上一级、子目录、最近用过的目录）或项目 → 选 Harness（`mode`、`model`、`thinking` 下拉，也可手填）与机器集），下面是全部会话表（列照 `v0.1.1-rc`，没有「第一条消息」列；按状态、归属、Goal、Workflow 过滤与翻页，带报告角标），点行开会话 | `/api/sessions*`、`/api/live` 的 `blocks`/`delta`、`/api/clients`、`/api/catalog`、`/api/projects`、`/api/jobs?session_id=`、偏好 `harness_enabled`、别名、`fold`、`message_fold`、`composer_items`、`recent_folders` | `messages`、`cancel`、`takeover`、`handback`、`retry`、`close`、`confirm-close-failed`、`config`；`POST /api/sessions`；目录浏览 `POST /api/tools/call`（只 `view`）；`recent_folders` |
| `router` | 右栏「Router」页签，占整列高：头部（状态、机器、Harness、「会话页」）、最近一轮失败的红色横幅、对话流与输入卡（与会话页同一组件）、输入卡上方的待投递队列（每条「取回」：丢弃这条事件并把原文放回输入框草稿，与发送互斥）、默认收起的历史区（已投递带轮次跳转、已丢弃带原因；在这里填原因丢弃） | `/api/sessions?owner=server`、`/api/sessions/{id}`、`/api/events` | `POST /api/router/messages`、`POST /api/events/{id}/drop`、会话 `cancel`、`config` |
| `reports` | 中栏 `R`、`P` 两类：空态「还没有显示过报告」与待答入口；报告视图的第 2 行是单行控制条：入口菜单（上方最近 10 个、下方全部，按 Goal 归组，待答在前带数）、版本菜单（时间线）、分享开关与链接复制、回复数与回复抽屉开关、推送者角色、`↗`、跳推送者会话；回复抽屉列出历史作答与反馈，可写反馈（草稿 `report:<id>:<version>`）；下面 iframe 嵌报告页（带 `lang`、`style`），作答与反馈在页内由报告组件完成。右栏「召回」页签：「等回答」与「存档」（展示报告、评审报告（默认折起））两组，行带种类、「显示中」标记、版本数与时间、跳会话钮；顶部一行筛选（Workflow、会话、种类、只看待答）与翻页 | `/api/reports*` | `PUT /api/reports/{id}/versions/{v}/share`、`POST /api/reports/{id}/feedback` |
| `shortcuts` | 右栏「Script」页签（只在 `control` 面）：按机器分组，每条命令一个按钮、右侧是最近一次运行的状态（从未、运行中、完成、退出码、失败），下方显示最后一行输出，可展开看最后 20,000 字；原地运行、不跳页 | `/api/shortcuts`、运行会话（`/api/sessions`、`blocks`） | `POST /api/shortcuts/{name}/run` |
| `terminals` | 中栏 `Bash` 类（`control` 面固定；`readonly` 面打开终端目标时按需出现，只显示「只读面不提供终端」，零 `/api/terminals*` 请求）：第 2 行（Shell、机器、目录、连接态、页内搜索与上下匹配、行列数、「结束」、`↗`），xterm 贴边铺满（`@xterm/xterm` 加 `@xterm/addon-fit`、`@xterm/addon-search`、`@xterm/addon-web-links`，懒加载），经第 6 节「终端 io」收发，颜色取 `--desk-term-*`；换走只断开、不结束；断开显示「已断开」与「重新连接」。右栏「Bash」页签（只在 `control` 面）：上半是内联新建（选机器 → 选目录 → 选 Shell → 开），下半按机器分组列终端（显示中的标记、在线与否、上次活动、接回确认、结束） | `/api/terminals`、`/api/terminals/{id}/io`、`/api/clients` | `POST /api/terminals`、`DELETE /api/terminals/{id}`、io 输入；`recent_folders` |
| `jobs` | 中栏「作业」类（按需出现、可关；从看板与会话的后台明细「看日志」或 `#view=job` 打开）：第 2 行是作业头（命令、Client、所属会话、状态、退出码、时间、「结束」（`queued`/`running` 时））；下面是日志（`VirtualList`；首页取尾部，上翻按偏移取更早的，收到 `jobs` 通知续取新输出、贴底时跟随）；左栏不单列作业 | `/api/jobs*` | `POST /api/jobs/{id}/kill` |
| `config` | 配置整页（`#view=config`，中栏类页签行末的齿轮进入，「← 返回桌面」）：桌面左侧 190 px 的分组目录（窄屏改成顶部横向滚动的标签条），分组照 `v0.1.1-rc`（偏好那组存在 `cfg.db`，不再叫「只在这个浏览器」），各可写块底部自带保存与撤销；分区：偏好（语言、主题（`"default"` 与已装载的兼容插件声明的主题）、时区与日期格式、长消息折叠行数、会话子页签上限、输入卡底栏的项目与顺序、按块默认折叠、Harness 别名（每个 Harness id 一格，照 `v0.1.1-rc` 排在偏好末尾））、机器（Client 列表：状态、版本、能力位、进行中的切换与逐个的切换历史；每台下一行 Harness 开关；配对码、注销、产物上传与列表、版本切换：选与该 Client 的 `os`/`arch` 相符的产物，Daemon 拒绝的码原样显示）、`cfg.db` 三张表、模型（照 `v0.1.1-rc` 排在 `cfg.db` 三张表之后：偏好 `model_alias` 的「模型 id / 别名」表，加一行、删行、保存与撤销，行按别名再按 id 排；存值与缺省表逐项相等（含没存过）时显示缺省表的说明，否则给「恢复默认」，确认后把缺省表写回）、主仓（详情与最近一次拒收的错误；首次登记表单只在未登记时出现）、Catalog 与项目、文档、插件（UIPlugin 列表与诊断）；`readonly` 面只有机器（只读的列表与切换历史）、主仓（只读）、Catalog 与项目、文档、插件，零 `/api/state/*`、`/api/cfg/*`、`/api/artifacts` 请求 | `/api/cfg/*`、`/api/state/*`、`/api/main-repo`、`/api/catalog`、`/api/projects`、`/api/docs`、`/api/ui/plugins`、`/api/clients`、`/api/clients/{name}/switches`、`/api/artifacts` | `PUT /api/cfg/*`、DeskState 写删、`PUT /api/main-repo`、`POST /api/join-codes`、`DELETE /api/clients/{name}`、`POST /api/artifacts`、`switch-version` |
| `telemetry` | 观测整页（`#view=telemetry`；三栏与配置页都没有入口，用户定）：整页宽排现有的观测内容（观测面板、Goal 瀑布、会话调用、慢调用、异常点、诊断），不另做视觉还原；按需查询、显式刷新（不进推送失效）；条形图用 CSS 宽度画，不引图表库 | `/api/telemetry/*` | — |

- 按钮使能、角标与派生态都在 Selector 里纯计算；只读面不渲染写列。使能只镜像前端看得到的前置条件；看不到的（Router 可用性、交接事件是否还在、预算与探索额度、返工冲突一类）不猜，按钮照常可点，由服务端拒，界面以 `role="alert"` 显示码与原文。
- 写控件（触发写命令的按钮与表单）带 `data-write="<命令名>"`（如 `goal.terminate`、`session.messages`），经 `<ControlOnly>` 在只读面物理不渲染；走查在只读面断言 `[data-write]` 为 0，并在 `control` 面的同一视图断言它大于 0。过滤、分页、折叠一类只读控件不带它。
- 两处以上共用的放 `ui/`，不跨区引用别区目录：会话页与 Router 的对话流与输入卡；看板与 Goal 详情的 Workflow 卡片；左栏、看板与 Goal 详情的色调与分组；新建会话与新建终端的选机器与选目录（含最近目录）。
- 只在 `control` 面有的右栏页签（Script、Bash）在贡献上标 `controlOnly`，外壳把页签头与内容一起包进 `<ControlOnly>`，只读面连页签头都不出、零请求；中栏 `Bash` 类同理（只读面只在打开终端目标时按需出现、只显示提示）。

## 10. 报告组件 v1

- **路径不变**：`/plugins/shell/static/sdk.js`、`/plugins/shell/static/kit/{review,present}.{js,css,svg}`、`/plugins/shell/static/kit/theme.css`；`share.html` 删除。Agent 写的报告页、已存的报告版本、后端报告页校验与 MCP 工具描述都锚定这些路径。
- **源码**：`web/report-kit/`（TS `strict`，同受第 3 节门禁，`report-kit/` 只豁免直接 I/O 一条），共享皮肤与语言模块，构建为三个零依赖的自包含 IIFE 单文件。
- **`window.desk`**：`sdk.js` 仍是不带 `async`/`defer`/`type="module"` 的同步脚本、先于 kit 加载，同步挂载冻结的 `{reportId, version, shared, ready, answer, skip, feedback}`：
  - URL 匹配：`/api/reports/{id}/versions/{v}/files/…`（`control`/`readonly`）或 `/s/{token}/…`（`share`），否则抛错。
  - `ready: Promise<DeskContext>`：`share` 面零请求即就绪（只读、无报告上下文）；`control`/`readonly` 面并行请求 `GET /api/reports/{id}?after_seq={v-1}&limit=1` 与 `GET /api/capabilities`，校验后给出 `{mode, readonly, kind, name, workflowId, sessionId, state, resolvedAt, withdrawnReason}`。
  - `answer(text)` → `POST /api/reports/{id}/answer {version, answer}`；`skip(reason?)` → `POST …/skip {version, reason}`；`feedback(text)` → `POST …/feedback {version, text}`；都先 `await ready` 守卫（`share`、`readonly`、类型不符、空文本直接 reject，不发请求），回执 `{report_id, version, session_id, turn_id}`，出错抛 `"<code>: <message>"`。
- **kit 行为**：`-R` 只在版本 `state = waiting` 时挂作答栏，其余终态冻结并显示终态；跳过可选填说明、直接通知来源会话；`readonly` 与 `share` 面不挂作答栏与反馈框、不读写本地存储；草稿键 `ail.review.draft.v1:<reportId>:<version>`、`ail.feedback.draft.v1:<reportId>:<version>`，只在 `control` 面，提交成功即删；`-P` 的触摸横滑在任何打开方式下都翻页（外壳不在报告 iframe 上切屏，第 8 节），不识别 `data-desk-tab`。标记约定（`main.review`、`section.question[data-id]`、`.choices`、`label[data-value]`、`data-multiple`、`data-recommended`、`[data-answer]`、`choicechange`；`main.deck`、`section.slide`、`data-chapter`、`data-step`、`data-focus`、`aside.notes`、`data-feedback`、`[data-interactive]`、`window.present`、`slideenter`/`slideleave`/`stepenter`）不变。
- **皮肤**：`?lang=zh|en`；`?style=` 只认同源的 `/plugins/<id>/<12 位十六进制构建号>/<路径>.css`（外壳传当前主题的样式表），不合即在页内告警并用缺省皮肤；`share` 面忽略 `style`。
- 已存版本里直接调旧 `window.desk.reply()`、同步读 `window.desk.report` 的页面不再可用（Clean-Slate 断代）。

## 11. 后端联动

只改 `ail-desk` 的读路由、响应组装与推送口，`ail-ui`、`ail-daemon` 的 UI 构建与上传，`scripts/release.py`；不动 `ail-engine`、四库结构、跨机协议、四监听面隔离。

- **读接口**（`spec/contracts/api/routes.yaml`）：
  - `GET /api/catalog`：`goals` 为 `[{ref, input_schema, nodes: [{id, workflow, depends_on}]}]`；`workflows` 为 `[{ref, role_class, graph, closing_mode, budget_exempt, chain: [{node, role, rollback_to, max_rounds}]}]`（与 `roles[]` 一样用 `ref` 作标识）；`harnesses` 为 `[{name, default_mode, capacity}]`；`roles[]` 加 `executor`、`tier`。
  - `GET /api/sessions` 与 `/api/sessions/{id}`：加 `wake_at`、`queued_at`、`machines: [{name, cwd}]`；详情加 `inbox`（≤ 50）与 `sub_calls`（≤ 50）；列表加 `before` 游标、`goal_id`/`workflow_id`/`status`/`owner` 过滤与 `has_more`。
  - `GET /api/sessions/{id}/blocks`：归入序号游标（`tail`、`before_seq`、`after_seq`、`limit`，不给游标等同 `tail=true`）与 1 MiB 字节上限，回 `has_more`；参数 `after` 改名 `after_seq`。
  - `GET /api/reports`：每项只带 `latest`、`version_count`、`waiting`，不再内嵌全部版本；加 `workflow_id`/`goal_id`/`session_id`/`kind`/`waiting` 过滤。
  - `GET /api/clients`：加 `active_switch`（`{id, from_version, to_version, phase, started_at} | null`）。
  - `GET /api/jobs`：加 `active`、`state` 过滤与 `has_more`；会话过滤参数 `session` 改名 `session_id`。
  - `GET /api/events` 与 `GET /api/clients/{name}/switches`：回 `{items, has_more}`（事件去掉 `next_before`；切换的 `before_seq` 改名 `before`），与会话、作业同属新近游标。
  - `POST /api/terminals`：成功回 200；全表成功状态只剩 200 与 202、204、302 三个例外。
  - 一致性规则写在 `routes.yaml` 头部：分页列表一律 `{items, has_more}`，不分页的全集列表（Client、产物、配置表、快捷命令、项目、终端）只回 `{items}`；分页只有序号游标与新近游标两族；收查询参数的路由对不认得的参数回 400；过滤参数与条目字段同名，引用实体一律 `<实体>_id`；错误体 `{code, message, details?}`，WebSocket 错误帧同形。观测与文档路由不在本次断代内，参数照现状写进 note。
- **推送**（`spec/contracts/api/live.yaml`、`live-emissions.yaml`）：帧字段 `session`、`turn` 改名 `session_id`、`turn_id`，与 HTTP 同名；终端 io 的 JSON 控制帧判别键由 `type` 改为 `t`，与 `/api/live` 一致（消息集写进 `routes.yaml`）；补齐每条写路径的 `changed`（逐条用例由 `contract_api_live_emissions_` 经真实写路由与真实 `/api/live` 断言，被拒的写不发）；`clients` 的 `id` 是 Client 名；新增 `artifacts` 种类；新增只推不存的 `interaction` 帧：Desk 把已收到的引擎通知、连接表与切换回调、作业与资源席位回调投影为 `DomainInteraction`，`from` 在入口处确定（HTTP 写路由为 `human`，MCP 工具调用为调用会话：Router 会话记 `router`、工作流会话记其工作流，引擎自发为 `desk`），不补发、不持久化。
- **旧主题剥离**：删 `official/ui/`、`official/theme-kit/` 与 `official/prompts/theme-{design,build,review}.md`；同时从 `official/plugin.yaml`（三个主题角色与 `theme-create` 模板）、`official/official.yaml`（`theme-create` 意图）、`official/bindings.yaml`（三条绑定）、`official/prompts/router.md`（存档清单与意图表）、`official/docs/readme.md`（目录表）删去对应条目（`x_6_official` 要求角色、提示词、绑定、意图一一对应，只删一半会断链）；`ail-config/build.rs` 去掉 `UI_SOURCES`；`ail-ui` 去掉内嵌主题；`scripts/release.py` 去掉 `themes`；删 `x_4_official_themes`。此后构建链只有 `npm --prefix web ci && npm --prefix web run build` → `cargo build`。
- **UIPlugin v1**（第 7 节）：
  - `ail-ui`：只嵌 `web/dist/`，不再读 `web/ail-ui.json`（删）；`build.rs` 用纯 `std` 校验 `index.html`（剥掉 HTML 注释后按标签扫描，跳过 `<script>`、`<style>` 正文）：恰有一个不带 `src`、正文非空的 `<script type="importmap">`，位于 `<head>` 内、早于所有 `<script type="module">` 与 `<link rel="modulepreload">`，正文含五个裸名；另有 `static/sdk.js` 与 `assets/*.js`。
  - `ail-desk`：`shell.rs` 不再要求清单、对内嵌文件跑同一校验，构建号与 `<meta name="ail-shell-build">` 注入不变；`ui_build.rs` 换成 v1 清单的解析与校验、`ui_bundles.host_api` 存 `MAJOR`（`ON CONFLICT` 时一并更新）、列出与 `static` 路径按第 7 节；启动时生效构建缺 `manifest.json` 或清单不合 v1（如旧格式只有 `ail-ui.json`）的：记 `ui.plugin_rejected`（`reason` 写明），不列出、不服务，Desk 照常启动；不做双格式兼容。
  - `ail-daemon`：清单文件名改 `manifest.json`；构建器按第 7 节；`ui-builder/package.json` 去掉 `react`、`react-dom`。
  - 门禁 5（`g5_`）：解析 import map，断言五个裸名齐全、都是同源路径，并顺着映射的模块继续离线扫描。
  - 日志：`ui.plugin_accepted` 的 `mode` 只剩 `prebuilt`、`client_build`。
- **报告组件**：后端报告页校验（`sdk.js` 同步先载、路径与顺序）不变；门禁 5 的离线扫描把 `static/sdk.js` 与 `static/kit/*` 纳入起点。
- **official 文档**：`official/docs/review-report.md`、`presentation-report.md` 与演示模板的讲稿按第 10 节改写（删外部评审与预览，改正「推送 `-P` 撤回 `-R`」「撤回后仍可作答」等与后端不符的说法，改用 `answer`/`skip`/`feedback`）。

## 12. 实施顺序

当前阶段是经典外观还原（第 8 节，用户定）：

1. 外观对照工具（第 13 节「外观对照」）与外壳（视觉基线与共用控件、全局通知条、左栏、中栏两层类页签与第 2 行控制条、整页与单独打开、右栏单选页签、窄屏覆层、第 6、7 节新增的偏好与接口；各区先原样挂进新落位）两条并行。
2. 两条都合入后四条并行：会话与 Router；看板与 Goal（含 Journal 与发起）；报告与召回；终端、Script、作业、配置整页（含 Client 管理）与观测整页。
3. 终验：`acceptance.md` F.1、F.5–F.11（F.2–F.4 是后端条目，本阶段不改后端、不跑）。

- 不改后端；产品与工作区版本不变，仍是 `0.2.0-rc`（用户定）；SDK 的 `HOST_API_VERSION` 因新增 `telemetry` 目标升到 1.1.0（第 7 节）。
- 验证范围（用户定）：各条与终验都不跑全量 `cargo test --workspace`，只跑前端门禁（`lint`、`typecheck`、`test`、`build`）、受影响的最小校验（如加依赖时外壳离线扫描 `g5_` 那一条）、真二进制走查与外观对照。
- 契约先改、实现在后：`navigation.yaml` 的新用例由外壳那一条转绿；与它并行的工作按 `acceptance.md`「契约先行时的判据」验收。

## 13. 测试与走查

- **单元与契约**（Vitest 两个 project：`*.test.ts` 在 `node`，`*.test.tsx` 在 `happy-dom`，组件经 `@testing-library/react` 渲染与查询）：`web/test/` 镜像源码结构；`domain` 与各 Store 用 `test/support/` 的 `Platform` 替身（假 HTTP、假 WebSocket、手动时钟）测；组件测试只测派生与交互，不测样式；契约用例逐条读 `spec/contracts/web/*.yaml` 与 `spec/contracts/ui/cases.yaml` 的 `load_cases`。测试名以 `acceptance.md` 的条目编号开头。
- **真二进制走查**（`npm --prefix web run e2e`，`web/e2e/`）：Node 脚本经 CDP 驱动无头 Edge；二进制路径由参数给，脚本不构建。脚本自己起隔离实例：独立的 `--data-dir`、`--state-dir`、`--instance dev-<任务号>` 与随机空闲回环端口，起 Desk（`control`、`readonly`、`share` 三面）与一个本机 Daemon（Client 名 `workstation`，兼作主仓 Client，主仓是脚本建的临时 Git 仓，带只用脚本引擎的 Playbook 模板），经 `control` 面的真实路由造数据（多节点 Goal 与完结分支、会话、报告、作业），结束只按记录的 PID 清理。隔离实例的 Daemon 不起真实 Harness：`PATH` 最前放一个与 Harness 程序同名的垫片（答 `--version`，其余转给 `ail-testkit` 的 `mock-acp-agent`），`MOCK_ACP_SCENARIO` 指向脚本写的 `prompt_steps` 剧本，Router 与 user 会话都跑模拟 Agent，消息正文即步骤（含 `mcp_call`，报告、后台作业由此造出）；模拟 Agent 只认步骤剧本，正文不是剧本的输入（人发的直聊消息、报告作答、跳过与反馈）那一轮以失败告终，走查核对送达只看会话里出现对应 `trigger` 的一轮，不看这一轮的成败；Router 会话全实例只有一个，事件只投给 `ready` 且可调度的它，一旦落 `failed`（`retry` 只重跑同一条输入）之后的 Router 事件就全停在待投递，所以走查发给 Router 的消息一律用步骤剧本，断言投递不收「已投递或待投递」二选一；`mock-acp-agent` 须与 `ail` 同目录（`cargo build -p ail-testkit --bin mock-acp-agent`），缺了即报错退出；不直写数据库。每个视图区一个脚本 `web/e2e/<区>.mjs`，汇总脚本一次列全；可重复的 `--walk <名>` 只跑点名的走查（开发中用），验收不筛选、全跑；全程断言控制台零错误零告警、网络请求全部同源。唯一的例外是走查故意触发的服务端拒绝（如 Daemon 拒绝版本切换的 422）：浏览器对任何非 2xx 的请求都会在控制台记一条 `Failed to load resource`，走查须在触发前按状态码与完整 URL 逐条登记（`Page.expectProblem`），登记的那一条剔除，登记了却没出现也算违规，不许按类别整体放过。视口：桌面 1440×900，窄屏 390×844（触摸事件模拟横滑）。
- **外观对照**（`npm --prefix web run look`，`web/e2e/look/`）：对 `v0.1.1-rc` 的二进制与候选二进制按同一份步骤逐页截图，生成并排对照页；两个二进制与 `mock-acp-agent` 的路径由参数给，脚本不构建。造数由候选二进制造一次，两版各用数据目录的一份副本（`ui-bundles/` 保持为空；终端与运行中的作业是 Desk 内存态，由脚本在每版启动后照同样参数现建）；每组从同样的界面状态开始：每组新开浏览器上下文，候选另在每组之前把服务端的 `shell` 偏好（第 6 节，如 `right_tab`、`columns`）恢复成它跑第一组之前的值（`v0.1.1-rc` 把这些存在浏览器本地，新上下文即复原）；隔离实例与清理同走查。页表 29 页（外壳、中栏各类、右栏各页签、浮层与窄屏三屏），视口桌面 1440×900 与窄屏 390×844，共 55 组；步骤只用可见文字、ARIA 角色与名称、flexlayout 自带的类名与产品已有的 `data-*`（如 `data-write`），不为截图加测试钩子；任何一步在任一版失败即该页失败，报出页、版本与步骤；`--only <页>` 只跑点名的页。对照由人逐页看，差异只许第 8 节开头允许的两类。
- **开源纯净**（用户定）：`web/` 的代码、测试与夹具，`spec/contracts/`，以及本工作台的文档里不写个人机器名、真实内网或 Tailnet 地址与本机个人路径。夹具里的机器用 `workstation`、`linux-builder` 一类泛化名，地址用 RFC 5737 示例段或回环，用户目录用 `/home/user`、`C:\Users\user`；真实机器与地址只记在 `hosts.md`。地址与路径由第 3 节的纯净脚本机械拦截，机器名由评审把关。
