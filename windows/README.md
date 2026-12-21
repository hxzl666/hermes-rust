# Hermes Windows (Hermes Reformed Desktop)

Hermes Reformed 桌面端源码：Native desktop shell for Hermes Agent（Electron + React/Vite）。

- 产品名：Hermes Reformed（`apps/desktop/package.json` 中 `productName`）
- 版本：0.2.3
- 平台：Windows 为主（Electron，含 mac/linux 打包脚本）
- 入口：`electron/main.cjs`，渲染进程 `src/main.tsx`

## 目录

```
apps/desktop/
  electron/     主进程代码（main、reformed-adapter、backend-probes、migrate 等）
  src/          React 渲染进程（app / components / hooks / lib / store / themes）
  scripts/      构建与打包脚本
  build/        native-deps 等构建资源
```

注：本仓仅含 `apps/desktop` 源码。`@hermes/shared`（`file:../shared` 依赖）不在本包内，完整构建需补齐该包。

## 构建

```bash
cd apps/desktop
npm install
npm run build        # tsc + vite build（需先满足 scripts/assert-root-install.cjs 的根目录安装要求）
npm run dist:win     # Windows 下交叉构建并打包（设置 HERMES_TARGET_PLATFORM=win32）
npm run dev          # 开发模式（vite 5174 + electron）
```

常用脚本：`npm run test:desktop`、`npm run test:ui`、`npm run type-check`、`npm run lint`。

## 来源

由 `hermes-windows-src.tar.gz`（`hermes-windows/v020/orig/apps`）整理推送。已剔除打包残留 `apps/desktop/release/`（16MB Chromium LICENSES 等），仅保留源码。

## License

见各源文件头与 `package.json`（`private: true`，Nous Research）。本仓为源码归档推送。
