# Python 网页原型

早期工作台用 Python 服务端和网页客户端。源码与网页放在这里，供旧版行为对照，并为[原生迁移回归](../../tests/migration_workflows.py)生成旧数据库样例。

## 启动本机原型

使用 Python 3.12 或更新版本，从仓库根目录执行。Windows 也可双击 [start-windows.cmd](start-windows.cmd) 创建依赖环境并打开浏览器。

```sh
python -m pip install -r legacy/python/requirements.txt
python legacy/python/server.py start --open
```

浏览器打开 `http://127.0.0.1:8765`。默认工作数据仍放在启动目录下的 `state/`，管理凭据见 `state/owner.key`。需要单独的数据目录时，在 `start` 前传入 `--data <目录>`。

## 执行端和回归

在同一中心登记测试设备，再启动执行端。可用[两页 PDF 样本](../../tests/two-pages.pdf)复验转图和回传。

```sh
python legacy/python/server.py pair test-node --out test-node.device.json
python legacy/python/runner.py test-node.device.json
python legacy/python/tests/smoke.py
```

回归用临时中心、独立设备进程和本机模拟模型服务，检查 PDF、权限、设备分派、项目资料与断线回传。可加 `--browser-python <已安装 Playwright 的 Python>` 验证手机与电脑浏览器的交接，也可用 `--browser-exe <Edge 或 Chromium 路径>` 指定浏览器。
