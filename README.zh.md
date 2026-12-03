<p align="center">
  <img alt="辨疆（TerraBound）" src="docs/assets/logo-banner.svg" width="820">
</p>

<p align="center">
  <a href=".github/workflows/ci.yml"><img src="https://img.shields.io/badge/CI-GitHub_Actions-14b8a6?style=flat-square&amp;logo=githubactions&amp;logoColor=white&amp;labelColor=0f172a" alt="" height="20"></a>
  &nbsp;
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-38bdf8?style=flat-square&amp;labelColor=0f172a" alt="" height="20"></a>
</p>

<p align="center">
  <a href="README.md">English</a> &nbsp;·&nbsp; <strong>简体中文</strong>
  &nbsp;&nbsp;|&nbsp;&nbsp;
  <a href="https://terragroups.github.io/TerraBound-Docs/zh/">在线文档站</a> &nbsp;·&nbsp;
  <a href="https://terragroups.github.io/TerraBound-Docs/zh/docs/getting-started/quickstart/">快速上手</a> &nbsp;·&nbsp;
  <a href="https://terragroups.github.io/TerraBound-Docs/zh/docs/sdk/quickstart/">SDK 接入</a> &nbsp;·&nbsp;
  <a href="https://terragroups.github.io/TerraBound-Docs/zh/docs/reference/schema/">接口与规范</a>
</p>

---

**辨疆（TerraBound）** 是一款使用 Rust 编写的离线行政区划逆地理编码与原精度边界查询引擎。给定准备好的行政边界数据，引擎支持 `wgs84` / `cgcs2000` / `gcj02` / `bd09` 多坐标系，可将 `(longitude, latitude)` 解析为多级行政区划（`adm0`–`adm5`，支持运行期动态挂载 ADM4–ADM5 扩展切片），并支持 **`InMemoryEngine`（全内存）** 与 **`MmapEngine`（FlatGeobuf 内存映射按需解码）** 双模式运行，提供 Rust 核心库、CLI、HTTP 微服务、C ABI 与零第三方依赖 Python SDK。

## 快速体验

```bash
# 1. 编译与测试 Rust 工作区
cargo build --workspace --locked
cargo test --workspace --locked

# 2. 编译内置 MIT 合成测试样本为 FlatGeobuf (.fgb)
cargo run --locked -p terrabound-FGBbuilder -- --input data/sample/sample.geojson --output target/sample.fgb

# 3. 执行坐标解析并按 stable_id 取回原精度 GeoJSON 边界
cargo run --locked -p terrabound-cli -- resolve --data target/sample.fgb --mode mmap --lon 0.5 --lat 0.5 --snap false --json
cargo run --locked -p terrabound-cli -- boundary --data target/sample.fgb --mode mmap --stable-id sample_district --geojson
```

## 完整文档与配套仓库

所有面向用户的完整使用手册、架构基准、SDK 指南、数据流水线说明与 Schema 1 规范均统一维护在独立文档站（唯一真源）：

- **统一在线文档站**：[https://terragroups.github.io/TerraBound-Docs/zh/](https://terragroups.github.io/TerraBound-Docs/zh/)（[`TerraBound-Docs`](https://github.com/TerraGroups/TerraBound-Docs)）
  - [架构总览与行为约定（`allow_snap`、`no_match`/`ZZ`）](https://terragroups.github.io/TerraBound-Docs/zh/docs/getting-started/overview/)
  - [系统架构与实测性能基线](https://terragroups.github.io/TerraBound-Docs/zh/docs/engine/architecture/)
  - [FGB 编译、拓扑审计与发布打包](https://terragroups.github.io/TerraBound-Docs/zh/docs/engine/fgb-compiler-and-audit/)
  - [运行期 ADM4–ADM5 扩展切片](https://terragroups.github.io/TerraBound-Docs/zh/docs/engine/extensions-adm4-adm5/)
  - [C / C++ 与 Python SDK 详细指南](https://terragroups.github.io/TerraBound-Docs/zh/docs/sdk/guide/)
  - [Schema 1、HTTP/C ABI 与生产运维规范](https://terragroups.github.io/TerraBound-Docs/zh/docs/reference/schema/)
- **数据采集与多语言词典流水线**：[`TerraBound-Data`](https://github.com/TerraGroups/TerraBound-Data)（WOF、Natural Earth、HDX、天地图替换及 `i18n` 词典构建）。

## 贡献与开源许可

- 参见 [CONTRIBUTING.md](CONTRIBUTING.md)、[SECURITY.md](SECURITY.md) 与 [CHANGELOG.md](CHANGELOG.md)。
- 本仓库所有源码采用 [MIT 许可](LICENSE) 开源。
