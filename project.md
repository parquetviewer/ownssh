# OwnSSH — контекст проекта

> Файл для ИИ-агентов и новых людей в проекте. Описывает **как всё устроено сейчас**, а не как хотелось бы.
> Планы и road map — в [plan.md](plan.md).

## Что это

Десктопный SSH/SFTP-клиент на Electron. Одно окно: слева список серверов, справа рекурсивное дерево панелей (сплиты) с вкладками. Вкладка — либо терминал (xterm.js поверх ssh2 shell), либо файловый менеджер (SFTP). Тема — Tokyo Night, тёмная, хардкод.

Личный проект, один разработчик, Windows-first. macOS-сборка заявлена в конфиге, но не проверялась.

## Стек

| | |
|---|---|
| Runtime | Electron 28 (⚠️ EOL, см. plan.md) |
| UI | React 19 + TypeScript 6, Vite 5 |
| Терминал | @xterm/xterm 6 + addon-fit + addon-web-links |
| SSH/SFTP | ssh2 1.17 (в main-процессе) |
| Хранилище | electron-store 8 |
| Сборка | electron-builder 26 → portable .exe + zip |

**Чего в проекте нет:** git, тестов, линтера, CI, форматтера, CHANGELOG. Ничего из этого не подразумевается — не предлагай «запустить тесты», их нет.

## Команды

```bash
npm run dev      # vite (5173) + tsc main + electron, параллельно через concurrently
npm run build    # build:renderer (vite → dist/renderer) + build:main (tsc → dist/main)
npm run dist     # build + electron-builder → release/
```

`build.bat` — то же самое для Windows: просит админа, чистит кэш winCodeSign, собирает, открывает `release\`.

## Структура

```
src/
  main/                  # Node-процесс, полный доступ к ОС и сети
    index.ts             # окно + ВСЕ ipcMain-хендлеры + рекурсивная заливка папок
    ssh-manager.ts       # ssh2: shell-сессии и одноразовые SFTP-операции
    file-watcher.ts      # «открыть удалённый файл → следить → залить обратно»
    store.ts             # electron-store: CRUD серверов
    preload.ts           # contextBridge → window.api (единственный мост)
  renderer/              # React, без доступа к Node
    App.tsx              # список серверов (useState) + usePaneStore
    store/usePaneStore.ts  # дерево панелей и вкладок (обычный хук, не библиотека)
    store/useAppStore.ts   # ⚠️ мёртвый код, не используется
    components/          # PaneLayout, TabBar, Terminal, SftpView, Sidebar, ServerForm
    styles.css           # CSS-переменные + классы .app/.sidebar/.sftp-*
    global.d.ts          # тип window.api (дублирует preload.ts вручную)
  shared/types.ts        # ServerConfig, SftpEntry, IpcChannels (⚠️ IpcChannels устарел)
```

Точка входа приложения — `dist/main/main/index.js` (двойной `main/` из-за `rootDir: src`).

## Архитектура

**Три процесса, как в любом Electron:** renderer рисует → `window.api` (preload) → IPC → main делает сеть и ФС. `contextIsolation: true`, `nodeIntegration: false` — не ломать.

**Ключевая особенность:** renderer передаёт в main **весь объект `ServerConfig`** (включая пароль и путь к ключу) при каждом вызове. Main не хранит сессионное состояние серверов — только карту живых shell-сессий по `sessionId` в `ssh-manager.ts`.

### IPC-каналы

| Канал | Тип | Что делает |
|---|---|---|
| `servers:list` / `:save` / `:delete` | invoke | CRUD через electron-store |
| `ssh:connect` / `:connectWithPassword` | invoke | новая shell-сессия, ответ `{success, error?, authError?}` |
| `ssh:disconnect` | invoke | закрыть сессию |
| `ssh:input` / `ssh:resize` | send | ввод и размер терминала |
| `ssh:data` / `ssh:close` | main→renderer | вывод сессии, закрытие |
| `sftp:homeDir/stat/list/download/upload/mkdir/delete/rename` | invoke | одна операция = **одно новое SSH-соединение** |
| `sftp:startDrag` | invoke | скачать во временную папку и отдать в ОС (⚠️ сломано, нет иконки) |
| `sftp:uploadWithProgress` | invoke | файл или папка рекурсивно, прогресс через `sftp:uploadProgress` |
| `file:open` / `:uploadAtomic` / `:stopWatch` | invoke | открыть удалённый файл локально, залить через `.tmp`+rename, снять слежку |
| `file:changed` | main→renderer | локальный файл изменился, предложить заливку |

### Модель данных

```ts
ServerConfig { id, name, host, port, username, authType: 'password'|'key',
               password?, privateKeyPath?, color?, group?, createdAt, updatedAt }

PaneNode = LeafPane { type:'leaf', id, tabs: Tab[], activeTabId }
         | SplitPane { type:'split', id, direction:'h'|'v', ratio, first, second }
Tab      { id, serverId, type:'terminal'|'sftp', sessionId? }
```

Дерево панелей живёт только в памяти — раскладка **не сохраняется** между запусками. Серверы лежат в electron-store.

## Соглашения кода

- Без точек с запятой, одинарные кавычки, отступ 2 пробела.
- Компоненты — `export default function Name()`, стрелочные хелперы рядом в том же файле.
- Стили: **inline `style={{}}` + CSS-переменные**, классы только для крупных блоков (`.sftp-view`, `.btn`, `.modal`). Палитра: `--bg --bg2 --bg3 --surface --border --text --text-dim --accent --accent2 --green --red --yellow --cyan`. Новые цвета вводить только через переменные.
- Состояние — только React-хуки, никаких Redux/zustand/immer.
- Колбэки ssh2 всегда оборачиваются в `new Promise` в main-процессе.
- Комментарии на английском, секции — `// ---- Section ----`.
- Иконки — эмодзи в списках/меню, inline SVG для UI-кнопок.

## Инварианты и грабли (важно перед правками)

1. **Все три файла main-процесса имеют свою копию `buildConnectConfig`** — [ssh-manager.ts:221](src/main/ssh-manager.ts:221), [file-watcher.ts:96](src/main/file-watcher.ts:96), [index.ts:246](src/main/index.ts:246), и они уже разошлись (в третьей нет `readyTimeout`). Меняешь параметры подключения — правь все три или объединяй.
2. **Каждая SFTP-операция открывает и закрывает отдельное SSH-соединение.** Пула нет. Дроп 10 файлов = 10 коннектов на `stat` + 10 на заливку.
3. **`off*`-методы в preload делают `removeAllListeners`** — снимают слушателей у всех панелей сразу, не только у своей. При нескольких вкладках это ломает соседей.
4. Неактивные вкладки **остаются смонтированными** (`display: none`), а не размонтируются — соединения при переключении вкладок не рвутся, xterm не пересоздаётся.
5. Добавляешь метод в `window.api` — правь **три** места: `preload.ts`, `global.d.ts`, `ipcMain` в `index.ts`. Типы не выводятся автоматически.
6. `privateKeyPath` уходит в `fs.readFileSync` как есть — `~` не разворачивается, ключи с паролем не поддерживаются.
7. `f.path` у File-объектов при дропе — API Electron ≤31, при апгрейде рантайма отвалится.
8. В `dist/main/` лежит мусор от старого layout сборки (`index.js`, `preload.js`, `ssh-manager.js` в корне) — актуальный код в `dist/main/main/`.

## Известные баги

Разобраны с причинами и приоритетами в [plan.md](plan.md), Фаза 0. Кратко: меню «Open Terminal» на SFTP-вкладке открывает SFTP; `removeAllListeners` глушит соседние панели; drag из SFTP в ОС молча не работает (нет `assets/file-icon.png`); host key вообще не проверяется; ключ шифрования electron-store захардкожен в исходнике.
