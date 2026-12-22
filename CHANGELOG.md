# Changelog

## [0.2.0](https://github.com/ferdzo/dbmng/compare/v0.2.18...v0.2.0) (2026-12-22)


### Features

* **app:** build native GPUI desktop database IDE with gpui-kit ([728321d](https://github.com/ferdzo/dbmng/commit/728321df72d08cb51dc95554b9aa4631c2924a1b))
* **app:** detach GUI launch from terminal by default ([47eb3f8](https://github.com/ferdzo/dbmng/commit/47eb3f8540efcf16723ae4b657941d5977e060d3))
* **app:** detach GUI launch from terminal by default with --foreground opt-in ([eb75183](https://github.com/ferdzo/dbmng/commit/eb751837a45bce84b43b0964caf8778de9391bcf))
* **assets:** bundle real Devicon PostgreSQL and MySQL full-color logos ([26f8029](https://github.com/ferdzo/dbmng/commit/26f80296ac54b8b81375f2437a30e717072f6a35))
* **catalog,providers,ui:** add per-table trigger metadata, inspector tab, and CLI/MCP support ([3ef3a15](https://github.com/ferdzo/dbmng/commit/3ef3a1585863390bf67ffe779b9cafa7ffa080df))
* **cli:** add add, edit, show, test, and delete subcommands to dbmng connections ([1c1f064](https://github.com/ferdzo/dbmng/commit/1c1f064a1128eee123e1e4a91a38bbb1c93d8175))
* **core,cli:** add catalog inspection, SQL file runner, and read-only guard ([f291035](https://github.com/ferdzo/dbmng/commit/f2910359bb3834abbc8fb3bc3cf15d4fb1411aa5))
* **core,cli:** extract headless dbmng-core and add CLI (query, run, tables, describe) ([8f4b368](https://github.com/ferdzo/dbmng/commit/8f4b368b88b215e17b215d9a23832cec4614e99b))
* **core,cli:** extract headless dbmng-core and add dbmng query CLI ([f34cd4f](https://github.com/ferdzo/dbmng/commit/f34cd4faaa4dc52ffa6645777fc60ae7704ca4fc))
* **core,ui,cli:** add connection environment tags, sidebar grouping, and secret-free export/import ([46b7053](https://github.com/ferdzo/dbmng/commit/46b7053e8dc9257315d2702d31552e1febc0d48e))
* **core,ui:** add pure-Rust SSH tunnel support (russh) ([4d1d836](https://github.com/ferdzo/dbmng/commit/4d1d8361b74a44b70358cebea4c4be439e965c38))
* **core,ui:** add pure-Rust SSH tunnel support (russh) ([0843728](https://github.com/ferdzo/dbmng/commit/0843728bbbf278397be6aa62f6834ee7e3df877d))
* **database:** implement core traits, typed DbValue, capabilities, and lazy catalog cache ([f2d03bd](https://github.com/ferdzo/dbmng/commit/f2d03bd30ce968ad2006f9037c275a172a134368))
* **docs-bench:** add reproducible benchmarks, README, and benchmark report ([c93a03e](https://github.com/ferdzo/dbmng/commit/c93a03ef2bc6f8ecd7d58be6ef842c3e9dba37a6))
* **editor:** highlight full active SQL statement across lines/pages by default with gutter Play marker ([ac7c8fc](https://github.com/ferdzo/dbmng/commit/ac7c8fc667296a70a5e1c397754672f9d3cfd510))
* **files:** safe 128KB preview + streaming disk execution for multi-MB/GB SQL dumps and huge single lines ([96751c2](https://github.com/ferdzo/dbmng/commit/96751c20ae4230ca75dc4e57ca9a9fe445746d3d))
* **inspector:** add Table Structure Inspector and native DDL (PostgreSQL, MySQL, MariaDB, SQLite) ([7f56065](https://github.com/ferdzo/dbmng/commit/7f56065a02c308c2ffdfebeea50bedf4d66e2030))
* **inspector:** add Table Structure Inspector and native DDL across PostgreSQL, MySQL, MariaDB, and SQLite ([cf21ce8](https://github.com/ferdzo/dbmng/commit/cf21ce801da9231cb5664a6fdf6e31e117440b88))
* **keys:** support Ctrl/Cmd+W to close modals, query tabs, or window and add Cmd shortcuts ([ff458d4](https://github.com/ferdzo/dbmng/commit/ff458d4bc9a091299ba26bdbbae2f15003874c5a))
* **macos:** native macOS menu bar & quit app when last window closes ([b95d84f](https://github.com/ferdzo/dbmng/commit/b95d84f364543a4fd0d7e3589e18871704d67f1e))
* **macos:** register native macOS system menu bar and hide duplicate in-window menu bar ([ba7e5e6](https://github.com/ferdzo/dbmng/commit/ba7e5e69cf53a55d822fbaa8aa14ce08c896bdbf))
* **mcp:** add headless stdio MCP server (read-only by default) ([8122b87](https://github.com/ferdzo/dbmng/commit/8122b8727c3f5c04658df044955242b4f34dd9a5))
* **mcp:** add headless stdio MCP server (read-only by default) ([cb6f3d2](https://github.com/ferdzo/dbmng/commit/cb6f3d264b0241784adc6c5ad899be026b45fc70))
* **mongodb:** generate real collection DDL (createCollection + createIndex) ([83833d9](https://github.com/ferdzo/dbmng/commit/83833d9af5b023a149ba4a5d701d186297057e97))
* **mongodb:** generate real createCollection and createIndex DDL ([d645cbf](https://github.com/ferdzo/dbmng/commit/d645cbfc608e4419b245fbfb995e97a7659ff96e))
* **providers:** add MongoDB provider (official mongodb Rust driver) ([c897334](https://github.com/ferdzo/dbmng/commit/c89733446c1816d38e522bbbf6f56a3a977d5a4d))
* **providers:** add native CockroachDB, TiDB, ClickHouse, and SQL Server (MSSQL) providers ([fecf8c3](https://github.com/ferdzo/dbmng/commit/fecf8c3a5da047b41488099f7528ed7f303c7cd1))
* **providers:** add native SQLite and MariaDB database providers ([f96d66a](https://github.com/ferdzo/dbmng/commit/f96d66a0e52614ee67f3351aaeb2dc9fd0d3abfc))
* **providers:** add Oracle Database provider (official pure-Rust oracledb driver) ([555ef65](https://github.com/ferdzo/dbmng/commit/555ef65735259c87596c6eb2b20d6715c9038bbe))
* **providers:** add pure-Rust MongoDB provider backed by official mongodb driver ([2a8fcf3](https://github.com/ferdzo/dbmng/commit/2a8fcf3c56923b93a5082906d14a5dc801e121ce))
* **providers:** add pure-Rust Oracle Database provider backed by official oracledb driver ([ce4ee23](https://github.com/ferdzo/dbmng/commit/ce4ee232fbf58a5ea6b52734d57040e08f286ef2))
* **providers:** add pure-Rust Redis & Valkey support and NoSQL abstractions ([d58126b](https://github.com/ferdzo/dbmng/commit/d58126b10b62aea2d28b825dea545df46c226357))
* **providers:** add pure-Rust Redis & Valkey support and NoSQL abstractions ([e2923bb](https://github.com/ferdzo/dbmng/commit/e2923bbf21b9750e1bc84d770f32e6d7fb6f3915))
* **providers:** add ScyllaDB & Apache Cassandra provider (official scylla driver) ([89ee062](https://github.com/ferdzo/dbmng/commit/89ee0624623aaa4dbaf43ac6258249a60f8fa952))
* **providers:** add ScyllaDB & Apache Cassandra provider (official scylla driver) ([f3c3011](https://github.com/ferdzo/dbmng/commit/f3c30113257f80bf8019a17e71b35c2d21bf12e4))
* **providers:** implement native PostgreSQL and MySQL providers with integration tests ([a8ddb34](https://github.com/ferdzo/dbmng/commit/a8ddb347b24dd3649b05b80444f8ad8b5dbac037))
* **redis:** DataGrip-style key grid on SCAN and prefix folder double-click ([f60f403](https://github.com/ferdzo/dbmng/commit/f60f403caddee082ad8e8dda2a0a5d422c17e378))
* **result-engine,ui:** add JSON, JSONL, and SQL INSERT exports with native Save dialog ([d6ec76d](https://github.com/ferdzo/dbmng/commit/d6ec76d78ea32a3de39362b114b8ab2f0fec4c83))
* **result-storage:** implement bounded result engine, CSV export, SQLite store, and keyring credentials ([f538ddc](https://github.com/ferdzo/dbmng/commit/f538ddc559f8125176e085d0f57ef98cdb8053ff))
* **results:** add Cell Value Viewer drawer, JSON pretty-printing, tooltips & rich copy actions ([2af608f](https://github.com/ferdzo/dbmng/commit/2af608f01920bb7ea83b0d1ab8cd894d74d4659a))
* **results:** add expandable Cell Value Viewer drawer, JSON pretty-printing, tooltips, and rich copy menu ([9f832d2](https://github.com/ferdzo/dbmng/commit/9f832d2c1f361e7988daab047127bd8dbd63e136))
* **results:** bind Ctrl/Cmd+C (cell) and Ctrl/Cmd+Shift+C (row) in DataTable + one-click JSON row copy ([342b616](https://github.com/ferdzo/dbmng/commit/342b6160e74d37868ee52fc6a5bb8daeca9f9641))
* **sessions,files:** add explicit per-tab independent sessions and real SQL file Open/Save/Save As with external-change detection ([5775386](https://github.com/ferdzo/dbmng/commit/57753862a85a6679df563d5831e59d33d630c6b2))
* **sessions,files:** explicit per-tab sessions ([#2](https://github.com/ferdzo/dbmng/issues/2)) & real SQL file support ([#3](https://github.com/ferdzo/dbmng/issues/3)) ([8a04f89](https://github.com/ferdzo/dbmng/commit/8a04f89177005f4966b5532f0d941eb28817c0df))
* **shortcuts:** native macOS Cmd shortcuts (⌘K, ⌘⇧P, ⌘⏎, ⌘Q) & platform-aware UI labels ([b5e7b3a](https://github.com/ferdzo/dbmng/commit/b5e7b3ae452195a733c4352b0f60222a4409a019))
* **shortcuts:** native macOS Cmd shortcuts in Input context, Cmd+Shift+P, Cmd+Q, and ⌘ UI labels ([cb4265d](https://github.com/ferdzo/dbmng/commit/cb4265d8c56737207fffb1c9bf535bc46288992e))
* **sql-engine,ui,cli:** add :param and {{var}} parameter substitution ([67e09b5](https://github.com/ferdzo/dbmng/commit/67e09b55186ec1731d25fa88af05b8d2c11262eb))
* **sql-engine,ui,cli:** add safe-mode warnings for destructive SQL statements ([2f04f75](https://github.com/ferdzo/dbmng/commit/2f04f7579ce3f63322b56293093bb7ecb9d0b389))
* **sql-engine,ui,cli:** parameter / variable substitution (:param / {{var}}) ([5c45df3](https://github.com/ferdzo/dbmng/commit/5c45df39d23e0f9677fb2052659d9d062eac6e0d))
* **sql-engine,ui:** active sessions / running queries monitor with Kill Query ([60b1d08](https://github.com/ferdzo/dbmng/commit/60b1d0878f75cdfd175f35df30ba8c0b2bc8dc2b))
* **sql-engine,ui:** add active session monitor and Kill Query action ([a87be94](https://github.com/ferdzo/dbmng/commit/a87be94d603ba763e594f23e73b40121547cba58))
* **sql-engine,ui:** add dialect-aware EXPLAIN and EXPLAIN ANALYZE actions ([75ad950](https://github.com/ferdzo/dbmng/commit/75ad950c8f926c77a260d07b206e075cf69c29b1))
* **sql-engine,ui:** add FK-aware JOIN autocomplete and jump-to-referenced-row action ([b56abd6](https://github.com/ferdzo/dbmng/commit/b56abd6fc534c391545bb25baf0d65abdf4a9b7b))
* **sql-engine,ui:** add SQL formatting action and Cmd/Ctrl+Shift+F shortcut ([ad16230](https://github.com/ferdzo/dbmng/commit/ad16230a97821d6a15d5e01c6cf9b08ff8b540b7))
* **sql-engine,ui:** EXPLAIN / execution plan action (Cmd/Ctrl+Shift+E) ([c51a2f1](https://github.com/ferdzo/dbmng/commit/c51a2f17d4eec935fed3957123ef7568e513baf0))
* **sql-engine,ui:** SQL formatting action and shortcut (Cmd/Ctrl+Shift+F) ([b3a1219](https://github.com/ferdzo/dbmng/commit/b3a1219d67dd34b78e8f284afe3e65fc860e7501))
* **sql-engine:** implement dialect-aware lexer, statement splitter, diagnostics, and autocomplete ([82a0f7a](https://github.com/ferdzo/dbmng/commit/82a0f7a4e30c24b7014a7941236433c6aec18303))
* **sqlite:** add native OS Browse, New File, and :memory: picker in connection modal ([90b1ca0](https://github.com/ferdzo/dbmng/commit/90b1ca03ade13d01b1f4f1b3527b85c07a2da8b8))
* **sqlite:** add native OS file selector (Browse, New File, :memory:) in connection modal ([eaf3f10](https://github.com/ferdzo/dbmng/commit/eaf3f1011118a21cca9d3c70c1f45d152bc43472))
* **sql:** sequential multi-result script execution with stop-on-error and full multi-line statement selection ([44ab028](https://github.com/ferdzo/dbmng/commit/44ab02860d8599a2ae7bc6365d60642d69c4f41d))
* **ui:** add Command Palette (Ctrl+K), collapsible sidebar (Ctrl+B), hover-reveal browse, auto-sized grid columns, and live cursor position ([43d8ec2](https://github.com/ferdzo/dbmng/commit/43d8ec2728a3c6dc8411d2b6061624ea6360ebe8))
* **ui:** add interactive ER diagram schema viewer ([cfff8ff](https://github.com/ferdzo/dbmng/commit/cfff8ff51796b9c54205ee2aeb6206f486c89d14))
* **ui:** add interactive ER diagram schema viewer ([35c8915](https://github.com/ferdzo/dbmng/commit/35c891540e475b00986f9807526d80542ca304ed))
* **ui:** add New Query Console to database context menu ([7d623f5](https://github.com/ferdzo/dbmng/commit/7d623f51c60775c42f6832fd24fd90e8469b9035))
* **ui:** add right-click context menus across connections, explorer, tabs, editor, and result grid ([73715fb](https://github.com/ferdzo/dbmng/commit/73715fb7e026e14aad674dfe460c5d6b72b9a219))
* **ui:** adopt gpui-kit DataTable, bundle PostgreSQL/MySQL SVG logos, and remove thick window shadow border ([58ef739](https://github.com/ferdzo/dbmng/commit/58ef739956101ddc95e610cfa3e83ac1036de4d2))
* **ui:** explicit per-tab connection context, Graphite panel separation, history metadata, and selection-first execution ([9deda25](https://github.com/ferdzo/dbmng/commit/9deda25e7271d80d5d6481286ff166a77ceb6750))
* **ui:** implement Graphite design system tokens, activity bar, unified tree, and redesigned editor/results ([d0a2801](https://github.com/ferdzo/dbmng/commit/d0a2801d693f0892d71c99b846b69cab1d62318e))
* **ui:** implement Graphite v0.2.0 floating panels, titlebar menus, provider picker modal, and tab lifecycle ([136ea77](https://github.com/ferdzo/dbmng/commit/136ea7787f18284fb397815cd9e3b262adec9eeb))
* **ui:** show database.schema in query tabs and make both database and schema selectable in toolbar switcher ([ede78d0](https://github.com/ferdzo/dbmng/commit/ede78d0665b7ce46ee9ed17f9d139b8dab884e6a))
* **ui:** simplify toolbar/framing, anchor titlebar menus, add save & close confirmations ([550a6ff](https://github.com/ferdzo/dbmng/commit/550a6ff39d66c8f45ae0a7af819d3f967c64ac7d))
* **ui:** style query tabs as engine-branded [db@connection] pills with active accent border ([9054e24](https://github.com/ferdzo/dbmng/commit/9054e24ae2d2ca6e5d9fde68a6c33161105cea95))
* **ui:** sync active schema/database in editor toolbar pill with SET search_path/USE and clickable switcher ([c6dafa2](https://github.com/ferdzo/dbmng/commit/c6dafa27c66d546c9c4664bfffad81c98433ab70))
* **ui:** unify results header, center empty states, group command palette, and streamline edit modal ([a1cd3a9](https://github.com/ferdzo/dbmng/commit/a1cd3a9a97d267cce87263b6cda8b126930832f8))


### Bug Fixes

* **app:** set application identity, app_id, and window title to dbmng ([60cfd6f](https://github.com/ferdzo/dbmng/commit/60cfd6ff0957ea00386b0cfb99d735db11cc5caf))
* **app:** set application identity, Wayland/X11 app_id, and window title to dbmng ([7b16b32](https://github.com/ferdzo/dbmng/commit/7b16b321f2e8e23e2526ace86fcfb90ed9ffb5ea))
* **assets:** render Devicon plain PostgreSQL/MySQL SVGs via GPUI SvgRenderer for exact-pixel crispness ([04f5d93](https://github.com/ferdzo/dbmng/commit/04f5d93bad24d8ccb62c8b305ae39a94480bc572))
* **assets:** render full-color Devicon SVGs natively via GPUI img()/resvg instead of downscaled PNGs ([fb09a4d](https://github.com/ferdzo/dbmng/commit/fb09a4d1e0b7abfae91531a57ee57a22456ef613))
* **autocomplete:** replace typed prefix via LSP TextEdit and prefetch table columns on expand ([8b05d22](https://github.com/ferdzo/dbmng/commit/8b05d222371a3037d952e6aa787470fead148ad5))
* **cargo:** set default-members and default-run so plain cargo run launches dbmng ([d18b04d](https://github.com/ferdzo/dbmng/commit/d18b04d2347023f5ea8dd7a232ab477fce23938b))
* **ci:** drop --offline/--locked from release cargo build so workspace version bumps resolve cleanly ([c6942eb](https://github.com/ferdzo/dbmng/commit/c6942eb4de8cf27c6e44de409d651164f90977d0))
* **ci:** fix release cargo build after workspace version bump ([711ead7](https://github.com/ferdzo/dbmng/commit/711ead7efb3be45a385b1378cce70492b3dc4405))
* **ci:** fix release-please for Rust workspace version inheritance ([d4f4ae8](https://github.com/ferdzo/dbmng/commit/d4f4ae8dbc86a8609d49df4cd4e5d7e9d8412514))
* **ci:** use macos-latest runner in release workflow ([7def51b](https://github.com/ferdzo/dbmng/commit/7def51bffe4000f27da4624d18a2c4977d49369c))
* **ci:** use macos-latest runner in release workflow (macos-14 unsupported) ([23a4fd1](https://github.com/ferdzo/dbmng/commit/23a4fd1c3c0354cf57b3da79d2cb5f2b4c10ee02))
* **ci:** use release-please simple + toml extra-files for Cargo workspace inheritance ([bfa5072](https://github.com/ferdzo/dbmng/commit/bfa5072b4a03e9ae10711bd1b44cf4572591abbe))
* **cli,result-engine:** fix streaming/piping, URL parser, export escaping, ResultTable, and completion UTF-8 ([4a7b0c5](https://github.com/ferdzo/dbmng/commit/4a7b0c55e9a0daa7b71e2590aa4373f71a5610a5))
* **cli,result-engine:** fix streaming/piping, URL parser, export escaping, ResultTable, and completion UTF-8 ([9941c41](https://github.com/ferdzo/dbmng/commit/9941c41ea6a8011a0546b687eddaf19988426b77))
* **clickhouse:** decode AggregateFunction state columns as Bytes ([5338a6d](https://github.com/ferdzo/dbmng/commit/5338a6dd21826814fc2b85538d150d554df6f71b))
* **clickhouse:** decode AggregateFunction state columns as Bytes ([ebcde29](https://github.com/ferdzo/dbmng/commit/ebcde29f21e91c6e4184a8c802db7ab5c8bdc660))
* **clickhouse:** tolerate invalid UTF-8 and lone surrogates in JSON rows ([38d3bc2](https://github.com/ferdzo/dbmng/commit/38d3bc2f50f3d86ffedb56f772fe6951cc9d2929))
* **clickhouse:** tolerate invalid UTF-8 and lone surrogates in JSON rows ([508c3ce](https://github.com/ferdzo/dbmng/commit/508c3cef9ebe83f7b85b8669a0d567d47261dec6))
* **connection:** wrap test status banner, avoid PG username-as-db default, and auto-detect databases ([70e7a07](https://github.com/ferdzo/dbmng/commit/70e7a07248301646ce9dd0d9d21476e6caf9db40))
* **connection:** wrap test status banner, fix PG default DB, and auto-detect databases ([c93cac5](https://github.com/ferdzo/dbmng/commit/c93cac5b40ad365cd8e35c58f97306264b39fb26))
* **core:** implement ExecutionStream Drop cancellation and harden storage/profiles ([d9bf43e](https://github.com/ferdzo/dbmng/commit/d9bf43e88f4cbc847569834a2cbcc90491262399))
* **core:** implement ExecutionStream Drop cancellation and harden storage/profiles ([8283547](https://github.com/ferdzo/dbmng/commit/8283547f183efd470700e59800c1c5752159d6df))
* **core:** verify SSH tunnel host keys and fix tunnel teardown leaks ([8723048](https://github.com/ferdzo/dbmng/commit/87230485d259f68980df8ec3e8fa009f92a00c72))
* **core:** verify SSH tunnel host keys and fix tunnel teardown leaks ([337d526](https://github.com/ferdzo/dbmng/commit/337d5267b2e4dbbca557a4a879189117e2e17c3a))
* **files:** load SQL files off UI thread with 20MB cap, lossy UTF-8, and large-file fast path ([0ecfe2b](https://github.com/ferdzo/dbmng/commit/0ecfe2b7a04d24122c950b80c15bb7387d584e30))
* **files:** lower safe-preview threshold to 256KB (64KB preview) so 1.6MB dumps never freeze startup or editor ([a4eca2c](https://github.com/ferdzo/dbmng/commit/a4eca2cef2834257a9a4022d3f5376ec8a7b5e3b))
* **hardening:** bound all SQL file reads, avoid mutex unwrap panics, and fix UTF-8 tooltip slicing ([02b10f9](https://github.com/ferdzo/dbmng/commit/02b10f9be662321c64104e7a16379fde1a3cb0ba))
* **macos:** quit application when the last window is closed ([462ecba](https://github.com/ferdzo/dbmng/commit/462ecba181919336273e53e291bd5caf258b3fd4))
* **mcp:** concurrent stdin cancellation and per-statement query results ([3f8f7d2](https://github.com/ferdzo/dbmng/commit/3f8f7d28c8f07f0e6f9f1c6d53337aeccc5a4e46))
* **mcp:** concurrent stdin dispatch with request-scoped cancellation and per-statement results ([6441bd0](https://github.com/ferdzo/dbmng/commit/6441bd0cbd59ba875175bb9aae1b2270bb3de870))
* **mcp:** harden SQLite allowlist, session caching, and JSON-RPC handling ([663cf24](https://github.com/ferdzo/dbmng/commit/663cf24c41133342bfb02661f41959edc0f1a4c2))
* **mcp:** harden SQLite allowlist, session caching, and JSON-RPC handling ([432fcd7](https://github.com/ferdzo/dbmng/commit/432fcd7f6b7f1a4bd962664ba197a845b7629ff2))
* **mcp:** use engine-agnostic 'query' terminology and parameter instead of 'sql' ([c35d6bf](https://github.com/ferdzo/dbmng/commit/c35d6bfb9406009add76f82dfaa3307565d77ac0))
* **mcp:** use engine-agnostic query terminology (SQL, Redis, MongoDB) ([cb56645](https://github.com/ferdzo/dbmng/commit/cb56645da9f669e25a1664c4adfbc2b91c040065))
* **oracle:** use plain description without implementation details ([558a5c6](https://github.com/ferdzo/dbmng/commit/558a5c6e539be89ed39826033e2fd7bc0a527d1d))
* **postgres:** auto-switch tab database when browsing, counting, or querying tables in another database ([03692d0](https://github.com/ferdzo/dbmng/commit/03692d0846f31d3e16be157717dbe99aba381994))
* **postgres:** filter list_databases by CONNECT privilege and introspect each database on its own client ([7884a7f](https://github.com/ferdzo/dbmng/commit/7884a7f709a1c9ed84db104169e79b5d28224fb3))
* **providers:** fix MSSQL, Oracle, Postgres, MySQL, SQLite, ClickHouse, Scylla & TLS bugs ([5e8bc36](https://github.com/ferdzo/dbmng/commit/5e8bc365e1a3a7a2bfcbca4633da7d3eb3344302))
* **providers:** fix MSSQL, Oracle, Postgres, MySQL, SQLite, ClickHouse, Scylla & TLS bugs ([a781ae3](https://github.com/ferdzo/dbmng/commit/a781ae3a583fb2f61d7897364ef0ac14dfe2d375))
* **redis,sql-engine:** harden read-only guard and align identifier quoting ([e2a8c7f](https://github.com/ferdzo/dbmng/commit/e2a8c7fa2ab87bd458686cc37a12c4d4fb97e676))
* **redis,sql-engine:** harden read-only guard and align identifier quoting ([3b4f759](https://github.com/ferdzo/dbmng/commit/3b4f7596e8cccdb0a543083af74dc408e59d37ff))
* **redis,ui:** scan sparse Redis DBs fully and add New Query Console to DB context menu ([29a42d6](https://github.com/ferdzo/dbmng/commit/29a42d67f2edb2fbe77bbbd4e834bf8e939b94e3))
* **redis,ui:** type-aware key browsing, clear non-SQL diagnostics, hide Begin Tx ([af1439b](https://github.com/ferdzo/dbmng/commit/af1439b76233319193b0e168e5822ffb05835200))
* **redis:** isolate per-DB connections, use ConnectionInfo/TLS, and 1-RTT SCAN enrichment ([f72cd63](https://github.com/ferdzo/dbmng/commit/f72cd63e7f152a90f372327594db3660c66866c3))
* **redis:** isolate per-DB connections, use ConnectionInfo/TLS, and 1-RTT SCAN enrichment ([16cd445](https://github.com/ferdzo/dbmng/commit/16cd44523458b3b067062db39acb1859528dca6a))
* **release,ui:** publish draft releases after asset upload and trap ConnectionModal keyboard focus ([4c8b323](https://github.com/ferdzo/dbmng/commit/4c8b323900ffacd15a44916cc3f6543f01b9cce1))
* **release,ui:** publish draft releases after asset upload and trap ConnectionModal keyboard focus ([132aea3](https://github.com/ferdzo/dbmng/commit/132aea3fe844b5f51db1728c8e8001396e29667c))
* **release:** build Linux binary on ubuntu-22.04 (glibc 2.35) for broad compatibility ([0dccef0](https://github.com/ferdzo/dbmng/commit/0dccef01a307b8b58b2234a83268f779bc78fc79))
* **release:** build Linux release binary on ubuntu-22.04 (glibc 2.35) for broad distro compatibility ([6b8a200](https://github.com/ferdzo/dbmng/commit/6b8a20095239433162ceaf21b24214e612c29321))
* **security:** enforce Postgres SslMode, DB read-only sessions, Mongo URI redaction, and TLS validation ([a3c3a1e](https://github.com/ferdzo/dbmng/commit/a3c3a1e158d7cb0450da1104d195b768295278bf))
* **security:** enforce Postgres SslMode, DB read-only sessions, Mongo URI redaction, and TLS validation ([b144b13](https://github.com/ferdzo/dbmng/commit/b144b13a9f7754a8f0009bc9d4902c56b8750729))
* **security:** harden read-only checks, variable escaping, and MongoDB key order ([d704496](https://github.com/ferdzo/dbmng/commit/d704496106873f42ded60b7fe37c54454071e7a0))
* **security:** harden read-only checks, variable escaping, and MongoDB key order ([13d72ec](https://github.com/ferdzo/dbmng/commit/13d72ec8bce3f95341f2c36afb9f13f58a3bb119))
* **sql-engine,core:** incremental lexer-backed statement splitting in file runner ([5fe6002](https://github.com/ferdzo/dbmng/commit/5fe6002176f60add6f48045a6bf309d1e61a498e))
* **sql-engine,core:** use lexer-backed incremental statement splitting in file runner ([65901db](https://github.com/ferdzo/dbmng/commit/65901db950e8533168282ca67962cb3cecd66014))
* **ui,theme:** make table_active and selection translucent so table cell overlay doesn't cover text ([58ca8bd](https://github.com/ferdzo/dbmng/commit/58ca8bd376ef1d3e9306db547fe71ac6cb392673))
* **ui,theme:** use Theme::update so gpui-component tokens and base theme reconcile Graphite colors ([de5eabb](https://github.com/ferdzo/dbmng/commit/de5eabb3bbab9e90ff788ea03101b536024064f6))
* **ui:** allow closing the last tab with an empty state ([d504825](https://github.com/ferdzo/dbmng/commit/d504825025ea54f50f9147460803a0360c9f1828))
* **ui:** allow closing the last tab with an empty state ([9ae580c](https://github.com/ferdzo/dbmng/commit/9ae580c9bc7400dd0b95bf887c886206e2869c9d))
* **ui:** anchor namespace picker dropdown directly to toolbar trigger ([69dcf3b](https://github.com/ferdzo/dbmng/commit/69dcf3b27663967d91013fde765ac5045d3bba30))
* **ui:** bind workspace shortcuts in Editor/DataTable and focus workspace on launch ([d845e9f](https://github.com/ferdzo/dbmng/commit/d845e9f88034d1e7635076843e69c9bc9ea4ae61))
* **ui:** enable horizontal scrolling on query tab bar ([a8b0db1](https://github.com/ferdzo/dbmng/commit/a8b0db12de0446b95d4258acdaa7d52dc744c723))
* **ui:** enable horizontal scrolling on query tab bar and pin new-tab button ([0d89df5](https://github.com/ferdzo/dbmng/commit/0d89df561d87be1df1c85936bb419d094077e5e0))
* **ui:** expand SQL editor to full pane height, tighten connections list, and size filter input ([d1e03f5](https://github.com/ferdzo/dbmng/commit/d1e03f5c1ee2f15d2799bea513a69933040404f1))
* **ui:** fix engine picker row spacing, single-line truncation, and vertical scroll in ConnectionModal ([3cf36c0](https://github.com/ferdzo/dbmng/commit/3cf36c092b8e2d470b3cdf32355959e5d7579a46))
* **ui:** fix workspace data loss, execution races, session leaks, Dark Mode contrast, and Command Palette ([e3a6b43](https://github.com/ferdzo/dbmng/commit/e3a6b43a229254c30519d1f998fb12ce174bf1c7))
* **ui:** fix workspace data loss, execution races, session leaks, Dark Mode contrast, and Command Palette ([433aff1](https://github.com/ferdzo/dbmng/commit/433aff1f19055a7336cbe1bf1fd48fddcdf9a4b6))
* **ui:** fix zero-height scrollbar collapse and mouse-down toggle on connection & db/schema popovers ([650b792](https://github.com/ferdzo/dbmng/commit/650b792fd4872f03346fb742c18c20cb606bee74))
* **ui:** improve theme contrast, grid column widths, and Value Viewer ([e26b2ca](https://github.com/ferdzo/dbmng/commit/e26b2cad8e8049e8dc9fd37a4123a7cfd4537f6e))
* **ui:** improve theme hover/selection contrast, grid column widths, and Value Viewer ([95d7e2f](https://github.com/ferdzo/dbmng/commit/95d7e2f2dd4ac4f1927d60b8da803603397ba14d))
* **ui:** include default Cut/Copy/Paste/Select All and Undo/Redo in SQL editor context menu ([32db99a](https://github.com/ferdzo/dbmng/commit/32db99a10c8557dd51a389989f43c845bc702173))
* **ui:** prevent status bar text overlap and cap history preview work ([044e763](https://github.com/ferdzo/dbmng/commit/044e7631199c5ccd42dcc4e665c37da46b207876))
* **ui:** prevent status bar text overlap and cap history preview work ([33d0f40](https://github.com/ferdzo/dbmng/commit/33d0f40a611dfd173d4eacd261a8833067ee0594))
* **ui:** reconnect live and dedicated sessions when saving edited connection ([2782e4d](https://github.com/ferdzo/dbmng/commit/2782e4dd1dccaec81ac9e7b3fb4666103b80ce69))
* **ui:** reconnect live sessions when saving edited connection ([e834d19](https://github.com/ferdzo/dbmng/commit/e834d1998852751547a5e7ebe11b8cc169286fac))
* **ui:** remove duplicate theme toggle button from titlebar ([9cf9505](https://github.com/ferdzo/dbmng/commit/9cf950539e4ec5d076ea248a34b5e705f76fd76e))
* **ui:** remove excess top offset on anchored dropdown menus ([5061cff](https://github.com/ferdzo/dbmng/commit/5061cffae50711d888add7126ee744df846a21c2))
* **ui:** render SVG logos with GPUI text_color/currentColor and modernize tabs, search bar, and toolbar chrome ([ed388d5](https://github.com/ferdzo/dbmng/commit/ed388d56064c6076a538a003d205d90cab1719df))
* **ui:** reset Value Viewer on new query or tab switch ([ecf5ab3](https://github.com/ferdzo/dbmng/commit/ecf5ab32e9e90bbb2b2ccbbf7209446c75213d61))
* **ui:** reset Value Viewer on new query or tab switch ([3b7653d](https://github.com/ferdzo/dbmng/commit/3b7653d3f6eaf659f32b60af80e877727b32fe4c))
* **ui:** restore workspace focus when closing Command Palette or modals ([f58592e](https://github.com/ferdzo/dbmng/commit/f58592e34907e85eac510424039b892569c23953))
* **ui:** restore workspace focus when closing Command Palette or modals ([9c127d2](https://github.com/ferdzo/dbmng/commit/9c127d2cb43fbdedb6b2d9b3fc11fad8ac3b4939))
* **ui:** show ⌘K on macOS titlebar search bar & skip CI Rust builds on non-code PRs ([7cc905d](https://github.com/ferdzo/dbmng/commit/7cc905d3589278d05cd4d5faaa58a7c7a1eaa937))
* **ui:** show ⌘K on macOS titlebar search bar and skip CI Rust builds on non-code PRs ([b846810](https://github.com/ferdzo/dbmng/commit/b846810a52a35ff4e203e0e1f0a2099a82e2a7e2))
* **ui:** switch tab DB and escape glob chars in browse_redis_prefix ([ae6fb81](https://github.com/ferdzo/dbmng/commit/ae6fb815d8e8c230bb14dcde4c1fcc1276c1d4c5))
* **ui:** switch tab DB and escape glob chars in browse_redis_prefix ([6878763](https://github.com/ferdzo/dbmng/commit/687876305bd8c88030b9d8592a650061285e7a70))
* **ui:** use native FocusTrapElement to trap Tab focus in ConnectionModal ([58e8058](https://github.com/ferdzo/dbmng/commit/58e80589564f317f82f7d2b93af92ac9380318a6))
* **ui:** wrap toolbar and titlebar popovers in anchored() + occlude() so triggers never stretch or clip ([1994e27](https://github.com/ferdzo/dbmng/commit/1994e275c339b87e10c681b813917f8176a395a3))
* **window:** set WindowBackgroundAppearance::Transparent and WindowDecorations::Client for clean Wayland shadow edges ([738cba8](https://github.com/ferdzo/dbmng/commit/738cba8fd309b732c1e8bac66ba449631f1a65b9))
* **window:** wire gpui-component TitleBar and window_border for Wayland window controls, drag, edge resize, and double-click maximize ([9c31216](https://github.com/ferdzo/dbmng/commit/9c3121623394f9bbbbcd29134bd8a072fa7c5b1a))


### Performance

* **cli,result-engine:** zero-alloc result filtering, current_thread CLI, buffered stdout, thin LTO ([f7d00e6](https://github.com/ferdzo/dbmng/commit/f7d00e677f61ee69d098885cfa9638a522765d37))
* **database,core:** box StructuredDbError in DbError to shrink Result size ([789e256](https://github.com/ferdzo/dbmng/commit/789e25662453e17e7679c54aaea1df7ff4429646))
* **database,core:** box StructuredDbError in DbError to shrink Result size ([63bda33](https://github.com/ferdzo/dbmng/commit/63bda3381dd3024a90a8d272c0a7e4e42877fa0e))
* **editor:** disable soft-wrap and zero-alloc Rope length checks for &gt;256KB SQL files ([f8c0856](https://github.com/ferdzo/dbmng/commit/f8c0856cacb1640d0b8f1ab424f3558ce75ebfdc))
* **grid,storage:** bound inline JSON cell formatting and skip unknown engines in LocalStore ([f6685ba](https://github.com/ferdzo/dbmng/commit/f6685ba769cc49d343db58ef66d5fd4d3e53f27a))
* **grid,storage:** bound inline JSON cell formatting and skip unknown engines in LocalStore ([784649a](https://github.com/ferdzo/dbmng/commit/784649ab6bdf76b4acbcd093bb8ee217e1e0b2c8))
* **grid:** cap inline cell text to 200 chars and drop per-cell hitboxes/tooltips ([cac8ab3](https://github.com/ferdzo/dbmng/commit/cac8ab3dbb5ecb5e4b81e759b18ade64332405cd))
* **mcp:** consolidate to 2 LLM-native tools (inspect + query) with inline schema discovery ([28c0354](https://github.com/ferdzo/dbmng/commit/28c0354a5a636ed03aab678db44309c0e50078f3))
* **mysql,mssql:** isolate catalog introspection on dedicated lazy connections ([83db0ee](https://github.com/ferdzo/dbmng/commit/83db0ee20f6d9ab641503f6572cab7141b4f3be3))
* **mysql,mssql:** isolate catalog introspection on dedicated lazy connections ([a08e338](https://github.com/ferdzo/dbmng/commit/a08e33814b6fe9312f6e0c568f6cd27a7c5484f1))
* **oracle:** eliminate 4-way ALL_CONSTRAINTS join, ALL_OBJECTS scan, and DBMS_METADATA.GET_DDL ([1716913](https://github.com/ferdzo/dbmng/commit/1716913f57e5a1ae3b344def0abf4ffb38a44ed7))
* **oracle:** isolate catalog introspection on a dedicated lazy connection so user queries never block ([8f52751](https://github.com/ferdzo/dbmng/commit/8f52751e20630a70270161e6ccab838fc2b9801a))
* **redis:** group keys by prefix, drop connection mutex, skip SQL column prefetch ([ee44fdc](https://github.com/ferdzo/dbmng/commit/ee44fdcce26a62b71124e4b335a8c275dbd9a701))


### Miscellaneous

* **release:** bump minor on pre-1.0 feat commits and release 0.2.0 ([f198796](https://github.com/ferdzo/dbmng/commit/f198796256d54be85eb63ca4084b5e462c39c720))

## [0.2.18](https://github.com/ferdzo/dbmng/compare/v0.2.17...v0.2.18) (2026-12-22)


### Bug Fixes

* **release,ui:** publish draft releases after asset upload and trap ConnectionModal keyboard focus ([4c8b323](https://github.com/ferdzo/dbmng/commit/4c8b323900ffacd15a44916cc3f6543f01b9cce1))
* **release,ui:** publish draft releases after asset upload and trap ConnectionModal keyboard focus ([132aea3](https://github.com/ferdzo/dbmng/commit/132aea3fe844b5f51db1728c8e8001396e29667c))
* **security:** enforce Postgres SslMode, DB read-only sessions, Mongo URI redaction, and TLS validation ([a3c3a1e](https://github.com/ferdzo/dbmng/commit/a3c3a1e158d7cb0450da1104d195b768295278bf))
* **security:** enforce Postgres SslMode, DB read-only sessions, Mongo URI redaction, and TLS validation ([b144b13](https://github.com/ferdzo/dbmng/commit/b144b13a9f7754a8f0009bc9d4902c56b8750729))
* **ui:** use native FocusTrapElement to trap Tab focus in ConnectionModal ([58e8058](https://github.com/ferdzo/dbmng/commit/58e80589564f317f82f7d2b93af92ac9380318a6))

## [0.2.17](https://github.com/ferdzo/dbmng/compare/v0.2.16...v0.2.17) (2026-12-21)


### Bug Fixes

* **cli,result-engine:** fix streaming/piping, URL parser, export escaping, ResultTable, and completion UTF-8 ([4a7b0c5](https://github.com/ferdzo/dbmng/commit/4a7b0c55e9a0daa7b71e2590aa4373f71a5610a5))
* **cli,result-engine:** fix streaming/piping, URL parser, export escaping, ResultTable, and completion UTF-8 ([9941c41](https://github.com/ferdzo/dbmng/commit/9941c41ea6a8011a0546b687eddaf19988426b77))
* **providers:** fix MSSQL, Oracle, Postgres, MySQL, SQLite, ClickHouse, Scylla & TLS bugs ([5e8bc36](https://github.com/ferdzo/dbmng/commit/5e8bc365e1a3a7a2bfcbca4633da7d3eb3344302))
* **providers:** fix MSSQL, Oracle, Postgres, MySQL, SQLite, ClickHouse, Scylla & TLS bugs ([a781ae3](https://github.com/ferdzo/dbmng/commit/a781ae3a583fb2f61d7897364ef0ac14dfe2d375))
* **ui:** fix workspace data loss, execution races, session leaks, Dark Mode contrast, and Command Palette ([e3a6b43](https://github.com/ferdzo/dbmng/commit/e3a6b43a229254c30519d1f998fb12ce174bf1c7))
* **ui:** fix workspace data loss, execution races, session leaks, Dark Mode contrast, and Command Palette ([433aff1](https://github.com/ferdzo/dbmng/commit/433aff1f19055a7336cbe1bf1fd48fddcdf9a4b6))

## [0.2.16](https://github.com/ferdzo/dbmng/compare/v0.2.15...v0.2.16) (2026-12-21)


### Bug Fixes

* **core:** verify SSH tunnel host keys and fix tunnel teardown leaks ([8723048](https://github.com/ferdzo/dbmng/commit/87230485d259f68980df8ec3e8fa009f92a00c72))
* **core:** verify SSH tunnel host keys and fix tunnel teardown leaks ([337d526](https://github.com/ferdzo/dbmng/commit/337d5267b2e4dbbca557a4a879189117e2e17c3a))
* **mcp:** harden SQLite allowlist, session caching, and JSON-RPC handling ([663cf24](https://github.com/ferdzo/dbmng/commit/663cf24c41133342bfb02661f41959edc0f1a4c2))
* **mcp:** harden SQLite allowlist, session caching, and JSON-RPC handling ([432fcd7](https://github.com/ferdzo/dbmng/commit/432fcd7f6b7f1a4bd962664ba197a845b7629ff2))

## [0.2.15](https://github.com/ferdzo/dbmng/compare/v0.2.14...v0.2.15) (2026-12-20)


### Bug Fixes

* **core:** implement ExecutionStream Drop cancellation and harden storage/profiles ([d9bf43e](https://github.com/ferdzo/dbmng/commit/d9bf43e88f4cbc847569834a2cbcc90491262399))
* **core:** implement ExecutionStream Drop cancellation and harden storage/profiles ([8283547](https://github.com/ferdzo/dbmng/commit/8283547f183efd470700e59800c1c5752159d6df))
* **security:** harden read-only checks, variable escaping, and MongoDB key order ([d704496](https://github.com/ferdzo/dbmng/commit/d704496106873f42ded60b7fe37c54454071e7a0))
* **security:** harden read-only checks, variable escaping, and MongoDB key order ([13d72ec](https://github.com/ferdzo/dbmng/commit/13d72ec8bce3f95341f2c36afb9f13f58a3bb119))

## [0.2.14](https://github.com/ferdzo/dbmng/compare/v0.2.13...v0.2.14) (2026-12-20)


### Bug Fixes

* **ui:** allow closing the last tab with an empty state ([d504825](https://github.com/ferdzo/dbmng/commit/d504825025ea54f50f9147460803a0360c9f1828))
* **ui:** allow closing the last tab with an empty state ([9ae580c](https://github.com/ferdzo/dbmng/commit/9ae580c9bc7400dd0b95bf887c886206e2869c9d))

## [0.2.13](https://github.com/ferdzo/dbmng/compare/v0.2.12...v0.2.13) (2026-12-19)


### Bug Fixes

* **clickhouse:** decode AggregateFunction state columns as Bytes ([5338a6d](https://github.com/ferdzo/dbmng/commit/5338a6dd21826814fc2b85538d150d554df6f71b))
* **clickhouse:** decode AggregateFunction state columns as Bytes ([ebcde29](https://github.com/ferdzo/dbmng/commit/ebcde29f21e91c6e4184a8c802db7ab5c8bdc660))
* **ui:** prevent status bar text overlap and cap history preview work ([044e763](https://github.com/ferdzo/dbmng/commit/044e7631199c5ccd42dcc4e665c37da46b207876))
* **ui:** prevent status bar text overlap and cap history preview work ([33d0f40](https://github.com/ferdzo/dbmng/commit/33d0f40a611dfd173d4eacd261a8833067ee0594))

## [0.2.12](https://github.com/ferdzo/dbmng/compare/v0.2.11...v0.2.12) (2026-12-18)


### Bug Fixes

* **clickhouse:** tolerate invalid UTF-8 and lone surrogates in JSON rows ([38d3bc2](https://github.com/ferdzo/dbmng/commit/38d3bc2f50f3d86ffedb56f772fe6951cc9d2929))
* **clickhouse:** tolerate invalid UTF-8 and lone surrogates in JSON rows ([508c3ce](https://github.com/ferdzo/dbmng/commit/508c3cef9ebe83f7b85b8669a0d567d47261dec6))

## [0.2.11](https://github.com/ferdzo/dbmng/compare/v0.2.10...v0.2.11) (2026-12-16)


### Performance

* **database,core:** box StructuredDbError in DbError to shrink Result size ([789e256](https://github.com/ferdzo/dbmng/commit/789e25662453e17e7679c54aaea1df7ff4429646))
* **database,core:** box StructuredDbError in DbError to shrink Result size ([63bda33](https://github.com/ferdzo/dbmng/commit/63bda3381dd3024a90a8d272c0a7e4e42877fa0e))

## [0.2.10](https://github.com/ferdzo/dbmng/compare/v0.2.9...v0.2.10) (2026-12-15)


### Features

* **providers:** add ScyllaDB & Apache Cassandra provider (official scylla driver) ([89ee062](https://github.com/ferdzo/dbmng/commit/89ee0624623aaa4dbaf43ac6258249a60f8fa952))
* **providers:** add ScyllaDB & Apache Cassandra provider (official scylla driver) ([f3c3011](https://github.com/ferdzo/dbmng/commit/f3c30113257f80bf8019a17e71b35c2d21bf12e4))


### Bug Fixes

* **ui:** reset Value Viewer on new query or tab switch ([ecf5ab3](https://github.com/ferdzo/dbmng/commit/ecf5ab32e9e90bbb2b2ccbbf7209446c75213d61))
* **ui:** reset Value Viewer on new query or tab switch ([3b7653d](https://github.com/ferdzo/dbmng/commit/3b7653d3f6eaf659f32b60af80e877727b32fe4c))

## [0.2.9](https://github.com/ferdzo/dbmng/compare/v0.2.8...v0.2.9) (2026-12-15)


### Features

* **ui:** add interactive ER diagram schema viewer ([cfff8ff](https://github.com/ferdzo/dbmng/commit/cfff8ff51796b9c54205ee2aeb6206f486c89d14))
* **ui:** add interactive ER diagram schema viewer ([35c8915](https://github.com/ferdzo/dbmng/commit/35c891540e475b00986f9807526d80542ca304ed))

## [0.2.8](https://github.com/ferdzo/dbmng/compare/v0.2.7...v0.2.8) (2026-12-15)


### Features

* **core,ui:** add pure-Rust SSH tunnel support (russh) ([4d1d836](https://github.com/ferdzo/dbmng/commit/4d1d8361b74a44b70358cebea4c4be439e965c38))
* **core,ui:** add pure-Rust SSH tunnel support (russh) ([0843728](https://github.com/ferdzo/dbmng/commit/0843728bbbf278397be6aa62f6834ee7e3df877d))
* **mongodb:** generate real collection DDL (createCollection + createIndex) ([83833d9](https://github.com/ferdzo/dbmng/commit/83833d9af5b023a149ba4a5d701d186297057e97))
* **mongodb:** generate real createCollection and createIndex DDL ([d645cbf](https://github.com/ferdzo/dbmng/commit/d645cbfc608e4419b245fbfb995e97a7659ff96e))

## [0.2.7](https://github.com/ferdzo/dbmng/compare/v0.2.6...v0.2.7) (2026-12-10)


### Features

* **cli:** add add, edit, show, test, and delete subcommands to dbmng connections ([1c1f064](https://github.com/ferdzo/dbmng/commit/1c1f064a1128eee123e1e4a91a38bbb1c93d8175))
* **core,ui,cli:** add connection environment tags, sidebar grouping, and secret-free export/import ([46b7053](https://github.com/ferdzo/dbmng/commit/46b7053e8dc9257315d2702d31552e1febc0d48e))
* **sql-engine,ui:** active sessions / running queries monitor with Kill Query ([60b1d08](https://github.com/ferdzo/dbmng/commit/60b1d0878f75cdfd175f35df30ba8c0b2bc8dc2b))
* **sql-engine,ui:** add active session monitor and Kill Query action ([a87be94](https://github.com/ferdzo/dbmng/commit/a87be94d603ba763e594f23e73b40121547cba58))


### Bug Fixes

* **mcp:** use engine-agnostic 'query' terminology and parameter instead of 'sql' ([c35d6bf](https://github.com/ferdzo/dbmng/commit/c35d6bfb9406009add76f82dfaa3307565d77ac0))
* **mcp:** use engine-agnostic query terminology (SQL, Redis, MongoDB) ([cb56645](https://github.com/ferdzo/dbmng/commit/cb56645da9f669e25a1664c4adfbc2b91c040065))
* **ui:** reconnect live and dedicated sessions when saving edited connection ([2782e4d](https://github.com/ferdzo/dbmng/commit/2782e4dd1dccaec81ac9e7b3fb4666103b80ce69))
* **ui:** reconnect live sessions when saving edited connection ([e834d19](https://github.com/ferdzo/dbmng/commit/e834d1998852751547a5e7ebe11b8cc169286fac))

## [0.2.6](https://github.com/ferdzo/dbmng/compare/v0.2.5...v0.2.6) (2026-12-09)


### Bug Fixes

* **app:** set application identity, app_id, and window title to dbmng ([60cfd6f](https://github.com/ferdzo/dbmng/commit/60cfd6ff0957ea00386b0cfb99d735db11cc5caf))
* **app:** set application identity, Wayland/X11 app_id, and window title to dbmng ([7b16b32](https://github.com/ferdzo/dbmng/commit/7b16b321f2e8e23e2526ace86fcfb90ed9ffb5ea))

## [0.2.5](https://github.com/ferdzo/dbmng/compare/v0.2.4...v0.2.5) (2026-12-07)


### Features

* **providers:** add MongoDB provider (official mongodb Rust driver) ([c897334](https://github.com/ferdzo/dbmng/commit/c89733446c1816d38e522bbbf6f56a3a977d5a4d))
* **providers:** add Oracle Database provider (official pure-Rust oracledb driver) ([555ef65](https://github.com/ferdzo/dbmng/commit/555ef65735259c87596c6eb2b20d6715c9038bbe))
* **providers:** add pure-Rust MongoDB provider backed by official mongodb driver ([2a8fcf3](https://github.com/ferdzo/dbmng/commit/2a8fcf3c56923b93a5082906d14a5dc801e121ce))
* **providers:** add pure-Rust Oracle Database provider backed by official oracledb driver ([ce4ee23](https://github.com/ferdzo/dbmng/commit/ce4ee232fbf58a5ea6b52734d57040e08f286ef2))


### Bug Fixes

* **oracle:** use plain description without implementation details ([558a5c6](https://github.com/ferdzo/dbmng/commit/558a5c6e539be89ed39826033e2fd7bc0a527d1d))
* **ui,theme:** make table_active and selection translucent so table cell overlay doesn't cover text ([58ca8bd](https://github.com/ferdzo/dbmng/commit/58ca8bd376ef1d3e9306db547fe71ac6cb392673))
* **ui,theme:** use Theme::update so gpui-component tokens and base theme reconcile Graphite colors ([de5eabb](https://github.com/ferdzo/dbmng/commit/de5eabb3bbab9e90ff788ea03101b536024064f6))
* **ui:** improve theme contrast, grid column widths, and Value Viewer ([e26b2ca](https://github.com/ferdzo/dbmng/commit/e26b2cad8e8049e8dc9fd37a4123a7cfd4537f6e))
* **ui:** improve theme hover/selection contrast, grid column widths, and Value Viewer ([95d7e2f](https://github.com/ferdzo/dbmng/commit/95d7e2f2dd4ac4f1927d60b8da803603397ba14d))


### Performance

* **mysql,mssql:** isolate catalog introspection on dedicated lazy connections ([83db0ee](https://github.com/ferdzo/dbmng/commit/83db0ee20f6d9ab641503f6572cab7141b4f3be3))
* **mysql,mssql:** isolate catalog introspection on dedicated lazy connections ([a08e338](https://github.com/ferdzo/dbmng/commit/a08e33814b6fe9312f6e0c568f6cd27a7c5484f1))
* **oracle:** eliminate 4-way ALL_CONSTRAINTS join, ALL_OBJECTS scan, and DBMS_METADATA.GET_DDL ([1716913](https://github.com/ferdzo/dbmng/commit/1716913f57e5a1ae3b344def0abf4ffb38a44ed7))
* **oracle:** isolate catalog introspection on a dedicated lazy connection so user queries never block ([8f52751](https://github.com/ferdzo/dbmng/commit/8f52751e20630a70270161e6ccab838fc2b9801a))

## [0.2.4](https://github.com/ferdzo/dbmng/compare/v0.2.3...v0.2.4) (2026-12-07)


### Features

* **catalog,providers,ui:** add per-table trigger metadata, inspector tab, and CLI/MCP support ([3ef3a15](https://github.com/ferdzo/dbmng/commit/3ef3a1585863390bf67ffe779b9cafa7ffa080df))
* **sql-engine,ui,cli:** add :param and {{var}} parameter substitution ([67e09b5](https://github.com/ferdzo/dbmng/commit/67e09b55186ec1731d25fa88af05b8d2c11262eb))
* **sql-engine,ui,cli:** parameter / variable substitution (:param / {{var}}) ([5c45df3](https://github.com/ferdzo/dbmng/commit/5c45df39d23e0f9677fb2052659d9d062eac6e0d))
* **sql-engine,ui:** add FK-aware JOIN autocomplete and jump-to-referenced-row action ([b56abd6](https://github.com/ferdzo/dbmng/commit/b56abd6fc534c391545bb25baf0d65abdf4a9b7b))


### Bug Fixes

* **ui:** restore workspace focus when closing Command Palette or modals ([f58592e](https://github.com/ferdzo/dbmng/commit/f58592e34907e85eac510424039b892569c23953))
* **ui:** restore workspace focus when closing Command Palette or modals ([9c127d2](https://github.com/ferdzo/dbmng/commit/9c127d2cb43fbdedb6b2d9b3fc11fad8ac3b4939))

## [0.2.3](https://github.com/ferdzo/dbmng/compare/v0.2.2...v0.2.3) (2026-12-07)


### Features

* **result-engine,ui:** add JSON, JSONL, and SQL INSERT exports with native Save dialog ([d6ec76d](https://github.com/ferdzo/dbmng/commit/d6ec76d78ea32a3de39362b114b8ab2f0fec4c83))
* **sql-engine,ui,cli:** add safe-mode warnings for destructive SQL statements ([2f04f75](https://github.com/ferdzo/dbmng/commit/2f04f7579ce3f63322b56293093bb7ecb9d0b389))
* **sql-engine,ui:** add dialect-aware EXPLAIN and EXPLAIN ANALYZE actions ([75ad950](https://github.com/ferdzo/dbmng/commit/75ad950c8f926c77a260d07b206e075cf69c29b1))
* **sql-engine,ui:** add SQL formatting action and Cmd/Ctrl+Shift+F shortcut ([ad16230](https://github.com/ferdzo/dbmng/commit/ad16230a97821d6a15d5e01c6cf9b08ff8b540b7))
* **sql-engine,ui:** EXPLAIN / execution plan action (Cmd/Ctrl+Shift+E) ([c51a2f1](https://github.com/ferdzo/dbmng/commit/c51a2f17d4eec935fed3957123ef7568e513baf0))
* **sql-engine,ui:** SQL formatting action and shortcut (Cmd/Ctrl+Shift+F) ([b3a1219](https://github.com/ferdzo/dbmng/commit/b3a1219d67dd34b78e8f284afe3e65fc860e7501))

## [0.2.2](https://github.com/ferdzo/dbmng/compare/v0.2.1...v0.2.2) (2026-12-07)


### Bug Fixes

* **mcp:** concurrent stdin cancellation and per-statement query results ([3f8f7d2](https://github.com/ferdzo/dbmng/commit/3f8f7d28c8f07f0e6f9f1c6d53337aeccc5a4e46))
* **mcp:** concurrent stdin dispatch with request-scoped cancellation and per-statement results ([6441bd0](https://github.com/ferdzo/dbmng/commit/6441bd0cbd59ba875175bb9aae1b2270bb3de870))
* **sql-engine,core:** incremental lexer-backed statement splitting in file runner ([5fe6002](https://github.com/ferdzo/dbmng/commit/5fe6002176f60add6f48045a6bf309d1e61a498e))
* **sql-engine,core:** use lexer-backed incremental statement splitting in file runner ([65901db](https://github.com/ferdzo/dbmng/commit/65901db950e8533168282ca67962cb3cecd66014))

## [0.2.1](https://github.com/ferdzo/dbmng/compare/v0.2.0...v0.2.1) (2026-12-07)


### Features

* **app:** detach GUI launch from terminal by default ([47eb3f8](https://github.com/ferdzo/dbmng/commit/47eb3f8540efcf16723ae4b657941d5977e060d3))
* **app:** detach GUI launch from terminal by default with --foreground opt-in ([eb75183](https://github.com/ferdzo/dbmng/commit/eb751837a45bce84b43b0964caf8778de9391bcf))

## [0.2.0](https://github.com/ferdzo/dbmng/compare/v0.1.14...v0.2.0) (2026-12-07)


### Bug Fixes

* **redis,sql-engine:** harden read-only guard and align identifier quoting ([e2a8c7f](https://github.com/ferdzo/dbmng/commit/e2a8c7fa2ab87bd458686cc37a12c4d4fb97e676))
* **redis,sql-engine:** harden read-only guard and align identifier quoting ([3b4f759](https://github.com/ferdzo/dbmng/commit/3b4f7596e8cccdb0a543083af74dc408e59d37ff))
* **redis:** isolate per-DB connections, use ConnectionInfo/TLS, and 1-RTT SCAN enrichment ([f72cd63](https://github.com/ferdzo/dbmng/commit/f72cd63e7f152a90f372327594db3660c66866c3))
* **redis:** isolate per-DB connections, use ConnectionInfo/TLS, and 1-RTT SCAN enrichment ([16cd445](https://github.com/ferdzo/dbmng/commit/16cd44523458b3b067062db39acb1859528dca6a))
* **ui:** switch tab DB and escape glob chars in browse_redis_prefix ([ae6fb81](https://github.com/ferdzo/dbmng/commit/ae6fb815d8e8c230bb14dcde4c1fcc1276c1d4c5))
* **ui:** switch tab DB and escape glob chars in browse_redis_prefix ([6878763](https://github.com/ferdzo/dbmng/commit/687876305bd8c88030b9d8592a650061285e7a70))


### Performance

* **grid,storage:** bound inline JSON cell formatting and skip unknown engines in LocalStore ([f6685ba](https://github.com/ferdzo/dbmng/commit/f6685ba769cc49d343db58ef66d5fd4d3e53f27a))
* **grid,storage:** bound inline JSON cell formatting and skip unknown engines in LocalStore ([784649a](https://github.com/ferdzo/dbmng/commit/784649ab6bdf76b4acbcd093bb8ee217e1e0b2c8))


### Miscellaneous

* **release:** bump minor on pre-1.0 feat commits and release 0.2.0 ([f198796](https://github.com/ferdzo/dbmng/commit/f198796256d54be85eb63ca4084b5e462c39c720))

## [0.1.14](https://github.com/ferdzo/dbmng/compare/v0.1.13...v0.1.14) (2026-12-07)


### Features

* **providers:** add pure-Rust Redis & Valkey support and NoSQL abstractions ([d58126b](https://github.com/ferdzo/dbmng/commit/d58126b10b62aea2d28b825dea545df46c226357))
* **providers:** add pure-Rust Redis & Valkey support and NoSQL abstractions ([e2923bb](https://github.com/ferdzo/dbmng/commit/e2923bbf21b9750e1bc84d770f32e6d7fb6f3915))
* **redis:** DataGrip-style key grid on SCAN and prefix folder double-click ([f60f403](https://github.com/ferdzo/dbmng/commit/f60f403caddee082ad8e8dda2a0a5d422c17e378))
* **ui:** add New Query Console to database context menu ([7d623f5](https://github.com/ferdzo/dbmng/commit/7d623f51c60775c42f6832fd24fd90e8469b9035))


### Bug Fixes

* **redis,ui:** scan sparse Redis DBs fully and add New Query Console to DB context menu ([29a42d6](https://github.com/ferdzo/dbmng/commit/29a42d67f2edb2fbe77bbbd4e834bf8e939b94e3))
* **redis,ui:** type-aware key browsing, clear non-SQL diagnostics, hide Begin Tx ([af1439b](https://github.com/ferdzo/dbmng/commit/af1439b76233319193b0e168e5822ffb05835200))


### Performance

* **grid:** cap inline cell text to 200 chars and drop per-cell hitboxes/tooltips ([cac8ab3](https://github.com/ferdzo/dbmng/commit/cac8ab3dbb5ecb5e4b81e759b18ade64332405cd))
* **redis:** group keys by prefix, drop connection mutex, skip SQL column prefetch ([ee44fdc](https://github.com/ferdzo/dbmng/commit/ee44fdcce26a62b71124e4b335a8c275dbd9a701))

## [0.1.13](https://github.com/ferdzo/dbmng/compare/v0.1.12...v0.1.13) (2026-12-07)


### Features

* **mcp:** add headless stdio MCP server (read-only by default) ([8122b87](https://github.com/ferdzo/dbmng/commit/8122b8727c3f5c04658df044955242b4f34dd9a5))
* **mcp:** add headless stdio MCP server (read-only by default) ([cb6f3d2](https://github.com/ferdzo/dbmng/commit/cb6f3d264b0241784adc6c5ad899be026b45fc70))


### Performance

* **mcp:** consolidate to 2 LLM-native tools (inspect + query) with inline schema discovery ([28c0354](https://github.com/ferdzo/dbmng/commit/28c0354a5a636ed03aab678db44309c0e50078f3))

## [0.1.12](https://github.com/ferdzo/dbmng/compare/v0.1.11...v0.1.12) (2026-12-07)


### Bug Fixes

* **ui:** bind workspace shortcuts in Editor/DataTable and focus workspace on launch ([d845e9f](https://github.com/ferdzo/dbmng/commit/d845e9f88034d1e7635076843e69c9bc9ea4ae61))


### Performance

* **cli,result-engine:** zero-alloc result filtering, current_thread CLI, buffered stdout, thin LTO ([f7d00e6](https://github.com/ferdzo/dbmng/commit/f7d00e677f61ee69d098885cfa9638a522765d37))

## [0.1.11](https://github.com/ferdzo/dbmng/compare/v0.1.10...v0.1.11) (2026-12-07)


### Features

* **core,cli:** add catalog inspection, SQL file runner, and read-only guard ([f291035](https://github.com/ferdzo/dbmng/commit/f2910359bb3834abbc8fb3bc3cf15d4fb1411aa5))
* **core,cli:** extract headless dbmng-core and add CLI (query, run, tables, describe) ([8f4b368](https://github.com/ferdzo/dbmng/commit/8f4b368b88b215e17b215d9a23832cec4614e99b))
* **core,cli:** extract headless dbmng-core and add dbmng query CLI ([f34cd4f](https://github.com/ferdzo/dbmng/commit/f34cd4faaa4dc52ffa6645777fc60ae7704ca4fc))

## [0.1.10](https://github.com/ferdzo/dbmng/compare/v0.1.9...v0.1.10) (2026-12-07)


### Bug Fixes

* **ui:** remove excess top offset on anchored dropdown menus ([5061cff](https://github.com/ferdzo/dbmng/commit/5061cffae50711d888add7126ee744df846a21c2))


### Refactoring

* **theme:** switch dark and light palettes to pure neutral gray ([f6672f2](https://github.com/ferdzo/dbmng/commit/f6672f2e9c30491bef73852975d2f84557ef5fc2))
* **ui:** migrate to Graphite v0.4.0 Flat with neutral gray palettes ([a7f6854](https://github.com/ferdzo/dbmng/commit/a7f6854ff67d086fa940585e1854e23102cabfe9))
* **ui:** migrate to Graphite v0.4.0 Flat with neutral gray palettes ([f90338d](https://github.com/ferdzo/dbmng/commit/f90338dbb24e90596609031087f7b9dc156cce7b))
* **ui:** remove perpetual normal-state badges, trim redundant copy, and document UI restraint rules ([4e8604b](https://github.com/ferdzo/dbmng/commit/4e8604b72a823a2030e684a4c4db565260521596))

## [0.1.9](https://github.com/ferdzo/dbmng/compare/v0.1.8...v0.1.9) (2026-12-06)


### Bug Fixes

* **release:** build Linux binary on ubuntu-22.04 (glibc 2.35) for broad compatibility ([0dccef0](https://github.com/ferdzo/dbmng/commit/0dccef01a307b8b58b2234a83268f779bc78fc79))
* **release:** build Linux release binary on ubuntu-22.04 (glibc 2.35) for broad distro compatibility ([6b8a200](https://github.com/ferdzo/dbmng/commit/6b8a20095239433162ceaf21b24214e612c29321))


### Documentation

* **readme:** add CockroachDB, TiDB, ClickHouse & SQL Server to README ([1d48b4c](https://github.com/ferdzo/dbmng/commit/1d48b4c26f0def43c108ec4240cd11854dfba780))
* **readme:** list all 8 supported databases and document Value Viewer & grid copy shortcuts ([b7c89f7](https://github.com/ferdzo/dbmng/commit/b7c89f7c91a7685901371e4e2678adae28f2dfde))

## [0.1.8](https://github.com/ferdzo/dbmng/compare/v0.1.7...v0.1.8) (2026-12-06)


### Features

* **providers:** add native CockroachDB, TiDB, ClickHouse, and SQL Server (MSSQL) providers ([fecf8c3](https://github.com/ferdzo/dbmng/commit/fecf8c3a5da047b41488099f7528ed7f303c7cd1))
* **results:** add Cell Value Viewer drawer, JSON pretty-printing, tooltips & rich copy actions ([2af608f](https://github.com/ferdzo/dbmng/commit/2af608f01920bb7ea83b0d1ab8cd894d74d4659a))
* **results:** add expandable Cell Value Viewer drawer, JSON pretty-printing, tooltips, and rich copy menu ([9f832d2](https://github.com/ferdzo/dbmng/commit/9f832d2c1f361e7988daab047127bd8dbd63e136))
* **results:** bind Ctrl/Cmd+C (cell) and Ctrl/Cmd+Shift+C (row) in DataTable + one-click JSON row copy ([342b616](https://github.com/ferdzo/dbmng/commit/342b6160e74d37868ee52fc6a5bb8daeca9f9641))


### Bug Fixes

* **ui:** fix engine picker row spacing, single-line truncation, and vertical scroll in ConnectionModal ([3cf36c0](https://github.com/ferdzo/dbmng/commit/3cf36c092b8e2d470b3cdf32355959e5d7579a46))

## [0.1.7](https://github.com/ferdzo/dbmng/compare/v0.1.6...v0.1.7) (2026-12-06)


### Features

* **macos:** native macOS menu bar & quit app when last window closes ([b95d84f](https://github.com/ferdzo/dbmng/commit/b95d84f364543a4fd0d7e3589e18871704d67f1e))
* **macos:** register native macOS system menu bar and hide duplicate in-window menu bar ([ba7e5e6](https://github.com/ferdzo/dbmng/commit/ba7e5e69cf53a55d822fbaa8aa14ce08c896bdbf))


### Bug Fixes

* **macos:** quit application when the last window is closed ([462ecba](https://github.com/ferdzo/dbmng/commit/462ecba181919336273e53e291bd5caf258b3fd4))

## [0.1.6](https://github.com/ferdzo/dbmng/compare/v0.1.5...v0.1.6) (2026-12-06)


### Bug Fixes

* **ui:** enable horizontal scrolling on query tab bar ([a8b0db1](https://github.com/ferdzo/dbmng/commit/a8b0db12de0446b95d4258acdaa7d52dc744c723))
* **ui:** enable horizontal scrolling on query tab bar and pin new-tab button ([0d89df5](https://github.com/ferdzo/dbmng/commit/0d89df561d87be1df1c85936bb419d094077e5e0))


### Documentation

* **readme:** product-focused README and updated workspace screenshot ([ad0545e](https://github.com/ferdzo/dbmng/commit/ad0545e0ea02fac4c09898451341bcab6745a5c6))
* **readme:** product-focused README overhaul ([96b3458](https://github.com/ferdzo/dbmng/commit/96b34583ed0fc68c9f52fec4437d26fd6afed0c9))

## [0.1.5](https://github.com/ferdzo/dbmng/compare/v0.1.4...v0.1.5) (2026-12-06)


### Features

* **inspector:** add Table Structure Inspector and native DDL (PostgreSQL, MySQL, MariaDB, SQLite) ([7f56065](https://github.com/ferdzo/dbmng/commit/7f56065a02c308c2ffdfebeea50bedf4d66e2030))
* **inspector:** add Table Structure Inspector and native DDL across PostgreSQL, MySQL, MariaDB, and SQLite ([cf21ce8](https://github.com/ferdzo/dbmng/commit/cf21ce801da9231cb5664a6fdf6e31e117440b88))


### Bug Fixes

* **postgres:** auto-switch tab database when browsing, counting, or querying tables in another database ([03692d0](https://github.com/ferdzo/dbmng/commit/03692d0846f31d3e16be157717dbe99aba381994))


### Refactoring

* **ddl:** move generic dialect-aware TableDetails::render_ddl into dbmng-database ([be2d083](https://github.com/ferdzo/dbmng/commit/be2d083acb5589d596f98ce9aa5f4c903ba671c0))

## [0.1.4](https://github.com/ferdzo/dbmng/compare/v0.1.3...v0.1.4) (2026-12-06)


### Bug Fixes

* **ui:** show ⌘K on macOS titlebar search bar & skip CI Rust builds on non-code PRs ([7cc905d](https://github.com/ferdzo/dbmng/commit/7cc905d3589278d05cd4d5faaa58a7c7a1eaa937))
* **ui:** show ⌘K on macOS titlebar search bar and skip CI Rust builds on non-code PRs ([b846810](https://github.com/ferdzo/dbmng/commit/b846810a52a35ff4e203e0e1f0a2099a82e2a7e2))

## [0.1.3](https://github.com/ferdzo/dbmng/compare/v0.1.2...v0.1.3) (2026-12-06)


### Bug Fixes

* **ci:** drop --offline/--locked from release cargo build so workspace version bumps resolve cleanly ([c6942eb](https://github.com/ferdzo/dbmng/commit/c6942eb4de8cf27c6e44de409d651164f90977d0))
* **ci:** fix release cargo build after workspace version bump ([711ead7](https://github.com/ferdzo/dbmng/commit/711ead7efb3be45a385b1378cce70492b3dc4405))

## [0.1.2](https://github.com/ferdzo/dbmng/compare/v0.1.1...v0.1.2) (2026-12-06)


### Features

* **shortcuts:** native macOS Cmd shortcuts (⌘K, ⌘⇧P, ⌘⏎, ⌘Q) & platform-aware UI labels ([b5e7b3a](https://github.com/ferdzo/dbmng/commit/b5e7b3ae452195a733c4352b0f60222a4409a019))
* **shortcuts:** native macOS Cmd shortcuts in Input context, Cmd+Shift+P, Cmd+Q, and ⌘ UI labels ([cb4265d](https://github.com/ferdzo/dbmng/commit/cb4265d8c56737207fffb1c9bf535bc46288992e))
* **sqlite:** add native OS Browse, New File, and :memory: picker in connection modal ([90b1ca0](https://github.com/ferdzo/dbmng/commit/90b1ca03ade13d01b1f4f1b3527b85c07a2da8b8))
* **sqlite:** add native OS file selector (Browse, New File, :memory:) in connection modal ([eaf3f10](https://github.com/ferdzo/dbmng/commit/eaf3f1011118a21cca9d3c70c1f45d152bc43472))


### Bug Fixes

* **ci:** fix release-please for Rust workspace version inheritance ([d4f4ae8](https://github.com/ferdzo/dbmng/commit/d4f4ae8dbc86a8609d49df4cd4e5d7e9d8412514))
* **ci:** use release-please simple + toml extra-files for Cargo workspace inheritance ([bfa5072](https://github.com/ferdzo/dbmng/commit/bfa5072b4a03e9ae10711bd1b44cf4572591abbe))
