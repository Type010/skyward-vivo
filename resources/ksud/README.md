# 修补器资源

## KernelSU libksud.so

- 上游：<https://github.com/tiann/KernelSU>
- 来源：官方 Release 中 APK 的 `lib/arm64-v8a/libksud.so`
- 默认版本：最新 Release
- 固定版本：设置 `KSUD_RELEASE=v3.3.1` 后重新拉取
- 许可证：KernelSU 以 GPL-2.0 发布，源码和许可证见上游仓库

仓库不保存这个二进制。`scripts/fetch-ksud.sh` 会查询 GitHub 的最新 Release，
下载 APK，取出 `lib/arm64-v8a/libksud.so`，并校验它是 arm64 ELF，然后打印实际
版本和 SHA-256。`build.sh` 在本机缺少该文件时会自动调用它，GitHub 的 Release
构建也会先运行同一个脚本。

`managers.toml` 默认把这个修补器作为 KernelSU 管理器。镜像只带修补器，
不带管理器 APK。

其他管理器可以新增 `[[manager]]` 条目，指向自己的 arm64 `libksud.so`。
KernelSU 兼容的 `boot-patch` 命令行是必需的；构建会探测它支持的参数。
