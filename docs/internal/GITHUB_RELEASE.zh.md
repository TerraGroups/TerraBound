# GitHub 开源初版交付清单

[English](GITHUB_RELEASE.md) | [简体中文](GITHUB_RELEASE.zh.md)

初版交付 Rust 引擎源码、CLI、HTTP 服务、C ABI、Python SDK 源码和人工构造的示例数据。真实行政区划的覆盖率、精度和许可随用户选择的数据源而定。外部数据及其派生词典需单独完成来源、许可和质量核验（参见配套 `TerraBound-Data` 项目中的 `data/PROVENANCE.zh.md`）。

## 审计整改

| 发现 | 整改与验收 |
| --- | --- |
| 本地下载、词典和构建产物可能进入首次提交 | 收紧数据忽略规则，使用隔离 Git 索引检查候选路径。用测试锁定人工示例的来源摘要。 |
| 通用 `build/` 忽略规则排除了发布脚本 | 保留 `tools/build/` 源码，修正脚本根路径与文档命令，从隔离副本执行打包与校验。 |
| 初始文档命令、Docker 默认数据和现行查询字段不一致 | 统一 `adm0`、`stable_id` 等字段、示例路径与容器数据。CI 在 Linux 检查容器的 `/health`。 |
| 格式、Clippy 与失效的测试预期会阻断 CI | 恢复格式与 lint 检查，在 CI 中覆盖干净 Python wheel 安装与 C/Python 示例校验。 |
| 各平台可独立上传资产并提前形成发布 | 汇总通过测试的三个平台归档与摘要，统一建立待核验的草稿。 |

## 首次提交

1. 核对 GitHub 仓库地址与工作区 Git 状态。建立索引后，用 `git diff --cached --name-only` 检查首次提交。公开数据路径仅包含 `data/sample/` 下的三个示例材料（`sample.geojson`、`provenance.json`、`fixture-license.txt`）。
2. 按[贡献指南](../../CONTRIBUTING.md)从候选源码构建工作区，运行格式检查、Clippy、Rust 测试和 Python 集成测试。按 [README](../../README.zh.md) 生成示例 FGB，检查坐标解析、边界查询和数据集信息。
3. 在 GitHub 启用私密漏洞报告并确认维护者可接收通知。检查 Windows、Linux、macOS 的 CI 结果及 Linux 容器健康检查。

## 二进制发布

1. 确认发布提交及版本后，整理 [CHANGELOG](../../CHANGELOG.md)，再添加与工作区版本相对应的 `v` 标签。
2. 三个平台的发布构建和 Rust 测试通过后，工作流汇总归档及 `SHA256SUMS` 并创建 GitHub Release 草稿。检查归档中的可执行文件、FFI 库、头文件和示例材料，用对应平台的二进制编译 `sample/sample.geojson` 并查询 `(0.5, 0.5)`。
3. 核对草稿说明和 SHA-256 后再发布。需要包含 FGB 和可选词典的部署目录时，使用 [部署包打包及校验命令](https://terragroups.github.io/TerraBound-Docs/zh/docs/engine/fgb-compiler-and-audit/)生成带 `release.json` 的目录。
