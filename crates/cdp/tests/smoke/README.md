# Смоук Playwright

Проверяет `chromium.connectOverCDP` + `goto` + `evaluate` + `close` против настоящего сервера CDP (`untra serve`, когда cli подключит `untra-cdp`). В CI не входит: нужен playwright-core и страница.

Без сети: `playwright-core` распаковать заранее (каталог пакета), node — `/Volumes/Untra/tools/node-v22.11.0-linux-x64/bin/node`.

```
PLAYWRIGHT_CORE=<каталог playwright-core> UNTRA_CDP_URL=http://127.0.0.1:9222 \
UNTRA_SMOKE_URL=http://127.0.0.1:8080/ node crates/cdp/tests/smoke/smoke.js
```

Код возврата 0 и строка `ok` — успех. Та же последовательность команд без Playwright проверяется тестом `tests/playwright_flow.rs` на поддельном `Backend`.
