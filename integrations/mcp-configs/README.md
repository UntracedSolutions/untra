# Фрагменты конфига MCP

В JSON нет комментариев, поэтому куда класть каждый файл — здесь. Во всех: команда `untra mcp`, профиль задаётся только пользователем. Где в файле стоит `<ABSOLUTE-PATH-TO-PROFILE.json>`, подставьте абсолютный путь к файлу профиля; иначе значение берётся из переменной окружения `UNTRA_PROFILE` вашей среды.

| Файл | Куда | Ключ верхнего уровня |
|---|---|---|
| `cursor.mcp.json` | `.cursor/mcp.json` в проекте или `~/.cursor/mcp.json` | `mcpServers` |
| `vscode.mcp.json` | `.vscode/mcp.json` в проекте или `mcp.json` профиля пользователя (команда «MCP: Open User Configuration») | `servers` |
| `windsurf.mcp_config.json` | `.devin/mcp_config.json` в проекте или `~/.config/devin/mcp_config.json` (по документации Windsurf/Devin; формат не подтверждён страницей Windsurf, см. `SOURCES.md`) | `mcpServers` |
| `zed.settings.json` | слить в `settings.json` Zed (действие `zed: open settings file`) | `context_servers` |
| `cline.cline_mcp_settings.json` | `cline_mcp_settings.json`: в расширении — панель Cline, значок MCP Servers, вкладка Configure, «Configure MCP Servers» | `mcpServers` |
| `codex.config.toml` | дописать в `~/.codex/config.toml` | `[mcp_servers.untra]` |

Каталог сессии (cookies на диске) — аргументы `"--session", "<каталог>"` в `args` после `"mcp"`.
