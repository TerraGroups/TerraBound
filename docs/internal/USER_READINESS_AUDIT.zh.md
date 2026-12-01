# TerraBound 用户需求与功能审计

[English](USER_READINESS_AUDIT.md) | [简体中文](USER_READINESS_AUDIT.zh.md)

审计日期为 2026-11-25。范围包括当前工作区中的 Rust 引擎、CLI、HTTP、C ABI、Python SDK、数据工具及其公开文档。用户画像来自项目提供的接入方式，需求判断依据源码和样例验证。

## 结论

TerraBound 已经能解决一类具体需求，即使用一份已准备好的行政边界数据，在离线环境中将坐标映射到行政层级，并按代码或名称取回边界。对已有数据、能够控制输入和部署环境的团队，核心功能足以做技术验证。对于期望安装后立即查询真实地区、将普通 GIS 数据直接导入、按稳定身份串联查询，或把服务接入生产地图的用户，交付在整改前存在缺口。

初版适合定位为**自带行政边界数据的离线查询引擎**。真实世界的覆盖和精度取决于数据来源、处理过程及验收结果。人工样例只能验证接口流程。首次公开交付应优先解决安装、公开样例、数据导入和查询精度承诺。

## 按用户任务评估功能

| 用户任务 | 初始能完成的事 | 初始识别的缺口 |
| --- | --- | --- |
| 快速判断项目是否适用 | 用公开样例编译 FGB，查询坐标、导出边界、查看数据范围 | 缺少一页说明所需输入、预期结果、真实边界数据的获取责任以及默认吸附的业务影响 |
| 给一批坐标补行政区划 | 支持多级结果、精确命中、吸附、无匹配和 HTTP 批量 | 部分覆盖时难以区分数据缺口和区域外坐标。大量离线记录仍需要调用方处理分批、行标识和失败记录 |
| 将点查询结果关联到边界 | 可用行政代码和代码体系，或名称配合上级层级筛选 | 点查询返回 `stable_id`，公开边界查询结构原先没有对应过滤字段。同名搜索需要调用方处理多个候选 |
| 让地图随缩放级别加载边界 | 支持视口候选筛选、LOD、紧凑元数据和流式 GeoJSON | 视口仅筛选包围盒，客户端会接收整个要素。跨日期变更线的视口需要分两次查询。大范围查询缺少分页或游标 |
| 嵌入 C 或 Python 应用 | C ABI 提供坐标缓冲协商、完整边界结果和部署包加载。Python 封装可调用原生库 | Python 安装入口和端到端示例存在阻塞。大边界结果由 SDK 整体分配，低内存设备需要缩小查询范围 |
| 部署、更新和排查服务 | 提供健康检查、数据集信息、缓存统计、请求限额和部署包完整性校验 | 缺少面向运维的容量基线、数据版本追踪和发布回退说明，默认部署配置也缺少生产接入指南 |

## 已复现的代码与文档问题

| 优先级 | 发现与用户影响 | 解决方案与验收 |
| --- | --- | --- |
| P1 | Python 包元数据引用包根外的 README。实测构建 wheel 失败。自动定位库时，已有旧 release DLL 会优先于新编译的 debug DLL，实测旧 DLL 无法打开新样例 | 使用包内元数据。文档明确如何构建和选择原生库。CI 在干净环境构建、安装并查询样例，同时核对加载的库来自预期位置。 [包配置](../../bindings/python/pyproject.toml) · [库定位实现](../../bindings/python/terrabound/__init__.py) |
| P1 | C 快速入门链接的独立示例硬编码中国区划、Cork 和多语言要求。独立 Python 示例也依赖特定真实数据，实测用公开样例部署包运行失败 | 让公开 C 与 Python 示例接受仓库人工样例并核对命中和边界数量。真实数据演示说明依赖及预期结果。 [SDK 快速入门](https://terragroups.github.io/TerraBound-Docs/docs/sdk/quickstart/) · [C 示例](../../examples/sdk/sdk_example.c) · [Python 示例](../../examples/sdk/python_example.py) |
| P1 | 多国下载命令的空格分隔参数被拒绝，逗号分隔 dry-run 成功。后续缝合命令依赖用户自备掩膜和默认启用的本地覆盖图层 | 将直接导入、自行转换和 WOF 缝合列为三条路径。提供能从干净检出运行的最小配置、文件树、坐标系要求、预期输出和失败处理。 [工具指南](https://terragroups.github.io/TerraBound-Docs/zh/docs/engine/fgb-compiler-and-audit/) · `TerraBound-Data/etl/config.json` |
| P1 | 独立几何审计工具实测读取项目生成的单要素 FGB 时崩溃，索引跳过量需复核。文档宣称可直接审计 GeoJSON，但入口按 FGB 读取，工具所需的 `flatbuffers` 也未列入依赖 | 修复索引解析，明确支持的输入和依赖。使用单要素、多要素和截断文件验证报告输出及退出状态。明确单要素拓扑检查的范围。 [工具说明](https://terragroups.github.io/TerraBound-Docs/zh/docs/engine/fgb-compiler-and-audit/) · [审计实现](../../tools/check_geometry.py) · [工具依赖](../../tools/requirements.txt) |
| P1 | 规范称点查询始终使用原精度 L3。仅提供 L0–L2 时，实测服务仍启动并返回点查询结果。源码显示仅使用 LOD 目录时，独立 `--i18n` 路径不会进入加载分支。构建器还可能记录跳过档位后以成功退出 | 明确定义主库和渲染档位的关系。缺少原精度主库时拒绝启动，或要求用户显式接受降级并在 info 中显示所用档位。组合测试需核对缺档、无效词典、生成失败及重跑后的产物。 [LOD 规范](https://terragroups.github.io/TerraBound-Docs/zh/docs/reference/schema/) · [主库选择](../../crates/terrabound-core/src/lod.rs) · [服务参数](../../crates/terrabound-server/src/main.rs) · [构建器](../../crates/terrabound-FGBbuilder/src/main.rs) |
| P2 | 规范把要素计数响应头写成请求头，把视口筛选写成裁剪，也没有清楚说明普通编译与可选简化的差异。词典指南写的固定来源优先级与默认配置不同，mmap 性能描述缺少测试条件 | 补充可运行的 HTTP 请求和结果，说明筛选、简化与原精度行为。按配置解释词典优先级和回退。用具名数据集、机器条件和冷启动/热查询指标支撑性能陈述。 [接口规范](https://terragroups.github.io/TerraBound-Docs/zh/docs/reference/schema/) · [视口筛选](../../crates/terrabound-core/src/index.rs) · `TerraBound-Data/i18n/config.json` · [mmap 实现](../../crates/terrabound-core/src/mmap_engine.rs) |

## 额外的功能痛点

1. **匹配结果能否用于业务决策。** 样例区域外实测得到 `no_match`，同时返回占位国家代码 `ZZ`。调用方应根据 `match_type` 及 `resolved_level` 决策，避免把 `ZZ` 当作真实国家，也应为吸附结果设定业务阈值。初版应给出精确、吸附、无匹配三种示例，解释数据覆盖与未命中的关系。 [结果模型](../../crates/terrabound-core/src/model.rs)
2. **已找到的行政实体如何稳定取回。** 已在 `BoundaryQuery`、HTTP、CLI、C ABI 与 Python SDK 增加 `stable_id` 精确查询，支持直接用点查询返回的 `stable_id` $O(1)$ 取回原实体边界，并明确同名/重名候选排序与消歧规则。 [查询结构](../../crates/terrabound-core/src/model.rs)
3. **地图与 SDK 的大结果怎么消费。** 已在规范中说明空筛选、视口和精确查询各自的成本，记录流中断的客户端校验方式，以及跨日期变更线视口的拆分与去重方法。 [HTTP 流实现](../../crates/terrabound-server/src/boundary.rs) · [C ABI 规范](https://terragroups.github.io/TerraBound-Docs/zh/docs/reference/schema/)
4. **生产环境如何更新与排障。** 已在规范中补充不可变发布包校验、蓝绿目录切换、快速回退流程、服务资源预算监控与公网反向代理接入要求。 [服务资源预算](../../crates/terrabound-server/src/main.rs) · [部署包规范](https://terragroups.github.io/TerraBound-Docs/zh/docs/reference/schema/)

---

## 核实与整改记录（2026-11-25）

针对上述全部 P1、P2 问题及功能痛点，已完成逐项源码核实、代码修复、中英文双语文档同步（默认英文 `*.md` + 简体中文 `*.zh.md`）与自动化回归测试覆盖：

| 审计项 | 核实结论 | 整改内容与验收覆盖 |
| --- | --- | --- |
| P1：Python 包 `readme` 越界与动态库自动定位顺序 | 属实 | 新增包内 [`bindings/python/README.md`](../../bindings/python/README.md) 并改为 `readme = "README.md"`；工作区同时存在 `release` 与 `debug` 库时优先选取最新构建产物，`TERRABOUND_LIB` 缺失立即报错，并新增 `tb.library_path`；[`test_python_sdk.py`](../../tools/tests/test_python_sdk.py) 与 [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) 已覆盖干净 wheel 构建、独立虚拟环境安装与加载路径校验 |
| P1：C 与 Python 独立示例硬编码真实数据 | 属实 | 重写 [`sdk_example.c`](../../examples/sdk/sdk_example.c)、[`python_example.py`](../../examples/sdk/python_example.py) 与 [`CMakeLists.txt`](../../examples/sdk/CMakeLists.txt)，默认支持公开样本（`.fgb`/`.geojson`/`release.json`）验证精确命中、`no_match`、非法坐标及 `stable_id` 边界回查，同时保留命令行参数演示真实数据集；MSVC 与 Python 测试及 CI 已纳入端到端执行 |
| P1：多国下载参数与 ETL 默认耦合本地图层/掩膜 | 属实 | `downloader.py --countries` 同时支持空格与逗号分隔；`etl/config.json` 将本地示例 overlay 默认设为 `enabled: false`；`stitcher.py` 支持无 WOF/无掩膜的自有普通 GeoJSON 独立字段映射转换（路径 B）及无排除国家的免掩膜纯 WOF 转换（路径 C1），并在非法几何报错中输出实体 `stable_id` 与处置建议；[`tools/README.zh.md`](https://terragroups.github.io/TerraBound-Docs/zh/docs/engine/fgb-compiler-and-audit/) 已梳理三条路径 |
| P1：`check_geometry.py` 单要素 FGB 崩溃、输入限制与缺失依赖 | 属实 | 修正 `_fgb_index_nodes` 计算与全链路字节边界检查，新增 `.geojson`/`.json` 直接流式审计，截断/损坏文件输出 `container_error` 并以退出码 `2` 结束（拓扑问题退出码 `1`，通过为 `0`），在 [`requirements.txt`](../../tools/requirements.txt) 补齐 `flatbuffers>=23.0`；[`test_tools.py`](../../tools/tests/test_tools.py) 已覆盖单要素、多要素、GeoJSON 与截断文件 |
| P1：LOD 缺 `l3.fgb` 静默降级、`--lod-dir` 忽略 `--i18n`、构建器跳过档位仍退出 `0` | 属实 | `MultiLodEngine` 在无显式主库且缺 `l3.fgb` 时默认拒绝启动（提供 `--allow-degraded-lod` 显式降级开关），`/health` 与 `/api/v1/info` 新增 `primary_source` 字段；修复 `--lod-dir` + `--i18n` 加载与校验；`terrabound-FGBbuilder --lod-dir` 改为临时目录全档位构建校验通过后落盘，任一档失败非零退出且不污染原目录 |
| P2 & 功能痛点：`stable_id` 边界串联、规范勘误、词典优先级与实测性能基线 | 属实 | 在 `BoundaryQuery`、HTTP、CLI、C ABI、Python SDK 全链路新增 `stable_id` $O(1)$ 精确边界查询；修正 [`SCHEMA.zh.md`](https://terragroups.github.io/TerraBound-Docs/zh/docs/reference/schema/)、[`README.md`](../../README.md)、[`README.zh.md`](../../README.zh.md)、[`DESIGN.zh.md`](https://terragroups.github.io/TerraBound-Docs/zh/docs/engine/architecture/) 与 `TerraBound-Data/i18n/README.zh.md`，补充基于 45,586 面 `l3.fgb`（1,025.8 MiB）的实测冷/热性能指标 |
