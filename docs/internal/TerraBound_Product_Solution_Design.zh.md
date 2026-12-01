# 辨疆 (TerraBound) 产品与技术架构方案（初版规划存档）

[English](TerraBound_Product_Solution_Design.md) | [简体中文](TerraBound_Product_Solution_Design.zh.md)

> **说明**：本文档为项目立项阶段的产品目标方案存档。当前实际交付的数据结构（Schema 1）、HTTP 接口、C ABI 与运维契约请以 [`docs/SCHEMA.zh.md`](https://terragroups.github.io/TerraBound-Docs/zh/docs/reference/schema/) 与 [`docs/DESIGN.zh.md`](https://terragroups.github.io/TerraBound-Docs/zh/docs/engine/architecture/) 为准。

## 全球离线级 GPS 坐标反查行政区县产品与技术架构方案

---

## 1. 项目概览 (Project Overview)

### 1.1 项目命名与寓意
* **中文名称**：**辨疆**（辨疆引擎 / 辨疆 SDK）
* **英文名称**：**TerraBound**
* **信·达·雅内涵**：
  * **信（Accurate）**：“辨”即判定辨识（Point-in-Polygon 空间计算），“疆”即辖域疆界（Admin Boundaries）；“Terra”为大地，“Bound”兼具边界（Boundary）与落点归属（Inbound），契合空间地理计算本质。
  * **达（Expressive）**：“辨明疆界，身在何方”，中英文凝练通畅，传达“断网可用、多源通晓”的产品定位。
  * **雅（Elegant）**：取意《左传》“辨其疆畎”，兼具开源地理基础设施的工程质感。

### 1.2 核心愿景
打造一套**“轻量、合规、毫秒级响应、完全断网离线可用”**的多级行政区划逆地理编码与边界检索解析引擎及 SDK，解决远洋船舶、野外探测、车载车机、内网专网等无网环境下的精准定位归属难题。

---

## 2. 需求定义与设计目标 (PRD Specifications)

### 2.1 功能目标
1. **坐标输入**：接收全球任意经纬度坐标 `(Longitude, Latitude)` 及坐标系声明（支持 `WGS-84`、`GCJ-02`、`BD-09`，底层统一归一化为 `WGS-84`）。
2. **离线解析**：在**零网络连接**条件下，返回该坐标所处的国家、省/州、地市、区县标准化名称及标准代码。
3. **边界反查**：支持按唯一标识、行政代码、名称或视口包围盒导出原精度或多级简化边界。

### 2.2 核心设计指标
* **查询延迟**：热缓存单次判定微秒至亚毫秒级响应。
* **运行内存**：通过 `mmap` 内存映射与有界 LRU 几何缓存控制宿主应用常驻内存开销。
* **合规治理**：引擎源码与地理数据解耦，支持通过配置化覆盖图层与政策掩膜接入各国权威测绘数据。

---

## 3. 全球边界数据获取与合规治理

```text
                    【全球底图数据源】                          【本国权威数据源】
                  Who's On First (WOF)                     官方合规矢量 GeoJSON
                       │                                           │
                       ▼                                           ▼
           [剔除需替换国家/地区的几何]                      [校验本地权威多边形]
                       │                                           │
                       └─────────────────┬─────────────────────────┘
                                         ▼
                             【政策掩膜拓扑缝合层】
                               (WGS-84 / EPSG:4326)
                                         │
                                         ▼
                             【多语言词典与编码对齐】
                           (CLDR / Wikidata / GeoNames)
```

### 3.1 数据源角色矩阵

| 数据源 | 覆盖范围 | 授权协议 | 角色与策略 |
| :--- | :--- | :--- | :--- |
| **Who’s On First (WOF)** | 全球（200+ 国家/地区） | CC0 / CC-BY | 全球底图骨架，具备清晰的 `country -> region -> macrocounty -> county` 层级结构与多语言外部关联键。 |
| **各国官方测绘数据** *(如天地图)* | 特定国家/地区 | 依上游官方许可 | 通过 `custom_overlays` 与 `--policy-mask` 替换指定国家的全球底图面。 |
| **CLDR / Wikidata / GeoNames** | 全球 | Unicode / CC0 / CC-BY | 用于构建按 `stable_id` 索引的外部 `i18n/` 多语言词典包。 |

---

## 4. 存储格式横向评测与最终选型

| 评估维度 | 方案 A：SQLite + SpatiaLite | 方案 B：FlatGeobuf (`.fgb`) **【最终选型】** | 方案 C：自定义纯离散网格 (H3/S2) |
| :--- | :--- | :--- | :--- |
| **启动耗时** | 需建连接池与索引预热 | **亚秒级 `mmap` 扫描头部与叶节点（零坐标解码）** | 快 |
| **内存开销** | 中～高 | **有界（按需读取页 + 默认 64 MiB LRU 缓存）** | 中 |
| **边界精度** | 原生矢量 | **原生 `f64` 矢量（兼顾 L0–L2 可选简化档位）** | 受网格分辨率限制（存在台阶误差） |
| **运行时依赖** | 依赖 SQLite + GEOS/Proj | **Rust 原生 FlatBuffers + Packed Hilbert R-Tree** | 需自研编解码协议 |

> **选型决策：采用 FlatGeobuf (`.fgb`)**
> FlatGeobuf 基于 FlatBuffers 二进制编码并内置 **Packed Hilbert R-Tree** 空间索引，`MmapEngine` 打开时无需反序列化全部多边形顶点，查询时仅按字节偏移解码候选多边形。

---

## 5. 三阶段空间计算流水线

```text
                     离线输入：经纬度 (lon, lat) [WGS-84]
                                     │
                                     ▼
        ┌────────────────────────────────────────────────────────┐
        │ 第一阶段：R-Tree 包围盒粗筛                             │
        │ 从数万个行政面快速收敛至 0 ~ N 个候选多边形              │
        └────────────────────────────┬───────────────────────────┘
                                     │
                    ┌────────────────┴────────────────┐
                    ▼ ( 精确落入面内 )                 ▼ ( 未命中且开启 allow_snap )
        ┌───────────────────────────────┐ ┌───────────────────────────────┐
        │ 第二阶段：精确多边形射线法     │ │ 第三阶段：测地线边界动态吸附   │
        │ 含内孔洞排除；按最深层级与     │ │ 搜索阈值内最近外环/孔洞线段    │
        │ stable_id 字典序确定唯一归属   │ │ 返回 nearest_snap 与米制距离   │
        └───────────────┬───────────────┘ └───────────────┬───────────────┘
                        │                                 │
                        └────────────────┬────────────────┘
                                         ▼
                         [组装多语言展示名称并返回 JSON]
```

### 5.1 特殊地理与业务边界处理（现行实现约定）
1. **`±180°` 日期变更线**：跨经线多边形在数据准备阶段切分为东/西两部分；运行时将 `-180°` 与 `+180°` 等价处理，并在吸附搜索时双向展开包围盒。
2. **沿海与岛屿漂移**：通过 `allow_snap` 与 `snap_threshold_meters`（默认 `50,000` 米，上限 `100,000` 米）吸附最近边界并返回 `snap_distance_meters`。
3. **未命中区域（`no_match`）**：超出已加载多边形及吸附阈值时返回 `match_type = "no_match"`、`resolved_level = null`、`stable_id = null` 及占位码 `adm0.code = "ZZ"`（详见 [`docs/SCHEMA.zh.md`](https://terragroups.github.io/TerraBound-Docs/zh/docs/reference/schema/)）。
4. **无下级区划的国家/地区**：缺失的 `adm1..adm4` 保持 `null`，`resolved_level` 如实反映命中的真实层级（`0..4`），不伪造虚拟下级区县。

---

## 6. 交付形态

1. **跨平台嵌入式 SDK（`terrabound-ffi` + `bindings/python`）**：提供 C ABI（`terrabound.h`）动态库/静态库及零第三方依赖的 Python `ctypes` 封装。
2. **有界离线 HTTP 微服务（`terrabound-server`）**：单二进制或极简容器部署，提供 `/health`、`/api/v1/info`、`/api/v1/resolve`、`/api/v1/batch_resolve` 及支持 `L0`–`L3` 渐进加载的分块流式 `/api/v1/boundary`。
3. **命令行与数据治理工具链（`terrabound-cli`、`terrabound-FGBbuilder`、`tools/`）**：提供 FGB 编译、独立几何拓扑审计（`check_geometry.py`）、基准压测及带 SHA-256 摘要校验的发布打包工具（`release.py`）。
