# OwnSSH — контекст проекта

> Файл для ИИ-агентов и новых людей в проекте. Описывает **как всё устроено сейчас**, а не как хотелось бы.
> Планы и road map — в [plan.md](plan.md). Фаза 0 плана выполнена, этот файл уже описывает состояние после неё.

## Что это

Десктопный SSH/SFTP-клиент на Electron. Одно окно: слева список серверов, справа рекурсивное дерево панелей (сплиты) с вкладками. Вкладка — либо терминал (xterm.js поверх ssh2 shell), либо файловый менеджер (SFTP). Тема — Tokyo Night, тёмная, хардкод.

Личный проект, один разработчик, Windows-first. macOS-сборка заявлена в конфиге, но не проверялась.

## Стек

| | |
|---|---|
| Runtime | Electron 28 (⚠️ EOL, апгрейд — Фаза 4 плана) |
| UI | React 19 + TypeScript 6, Vite 5 |
| Терминал | @xterm/xterm 6 + addon-fit + addon-web-links |
| SSH/SFTP | ssh2 1.17 (в main-процессе) |
| Хранилище | свой шифрованный vault (AES-256-GCM); electron-store 8 остался только ради миграции |
| Сборка | electron-builder 26 → portable .exe + zip |

**Чего в проекте нет:** тестов, линтера, CI, форматтера. Ничего из этого не подразумевается — не предлагай «запустить тесты», их нет. Единственный автоматический гейт — `npm run typecheck`, он же встроен в `npm run build`.

## Команды

```bash
npm run dev        # vite (5173) + tsc main + electron, параллельно через concurrently
npm run typecheck  # обе программы: renderer (tsconfig.json) и main (tsconfig.main.json)
npm run build      # typecheck → vite (dist/renderer) → tsc main (dist/main)
npm run dist       # build + electron-builder → release/
```

`build.bat` — сборка и упаковка под Windows одним файлом, права администратора не нужны. Если electron-builder спотыкается на распаковке winCodeSign (в его архиве лежат macOS-симлинки, которые Windows не создаёт без отдельной привилегии), скрипт распаковывает пакет сам и повторяет попытку. На выходе `release\OwnSSH 1.0.0.exe` (портативный) и zip.

Оба tsconfig держать зелёными: vite сам типы не проверяет, без `npm run typecheck` ошибки уезжают в рантайм.

## Структура

```
src/
  main/                  # Node-процесс, полный доступ к ОС и сети
    index.ts             # окно + ВСЕ ipcMain-хендлеры + рекурсивная заливка папок
    ssh-config.ts        # ЕДИНСТВЕННОЕ место, где строится ssh2 ConnectConfig; connect()
    known-hosts.ts       # TOFU-проверка host key, known_hosts.json, промпт в renderer
    ssh-pool.ts          # пул SFTP-соединений (withSftp)
    ssh-manager.ts       # shell-сессии терминалов + SFTP-операции поверх пула
    file-watcher.ts      # «открыть удалённый файл → следить → залить обратно»
    vault-crypto.ts      # формат шифрованного контейнера (чистый node, без electron)
    vault.ts             # корневой ключ, идентичность устройства, миграция, приём чужого ключа
    pairing.ts           # формат кода сопряжения (чистый node)
    sync-model.ts        # записи, слияние LWW, надгробия (чистый node)
    sync.ts              # цикл обмена файлами через SFTP
    store.ts             # CRUD серверов поверх vault
    preload.ts           # contextBridge → window.api (единственный мост)
  renderer/              # React, без доступа к Node
    App.tsx              # список серверов + usePaneStore + очередь host key промптов
    store/usePaneStore.ts  # дерево панелей и вкладок (обычный хук, не библиотека)
    tab-surfaces.ts      # постоянные DOM-контейнеры вкладок, переживающие перестройку дерева
    components/          # PaneLayout, TabBar, Terminal, SftpView, Sidebar, ServerForm, HostKeyPrompt, SyncSettings
    styles.css           # CSS-переменные + классы .app/.sidebar/.sftp-*/.modal
    global.d.ts          # тип window.api (дублирует preload.ts вручную)
    vite-env.d.ts        # типы vite + File.path (Electron-only, исчезнет в Electron 32+)
  shared/types.ts        # ServerConfig, SftpEntry, SshConnectResult, HostKeyRequest, KnownHostEntry
assets/
  icon.png               # 1024×1024, electron-builder сам делает из него .icns и .ico
  file-icon.png          # иконка перетаскивания файла в ОС
scripts/
  make-app-icon.js       # перерисовывает assets/icon.png (node scripts/make-app-icon.js)
```

Точка входа приложения — `dist/main/main/index.js` (двойной `main/` из-за `rootDir: src`).

## Архитектура

**Три процесса, как в любом Electron:** renderer рисует → `window.api` (preload) → IPC → main делает сеть и ФС. `contextIsolation: true`, `nodeIntegration: false` — не ломать.

**Renderer передаёт в main весь объект `ServerConfig`** (включая пароль и путь к ключу) при каждом вызове. Main не хранит справочник серверов — только живые shell-сессии по `sessionId` (ssh-manager) и пул SFTP-соединений (ssh-pool).

**Два вида соединений:**
- терминал — своё выделенное SSH-соединение на сессию, живёт, пока открыта вкладка;
- SFTP — пул в `ssh-pool.ts`: одно соединение на (host, port, user, хэш креденшелов), переиспользуется всеми операциями, закрывается через 30 с простоя, при обрыве операция один раз повторяется на свежем соединении.

**Хранилище.** Всё секретное лежит в `vault.bin` (userData): AES-256-GCM, ключ — HKDF-подключ от корневого ключа, который сгенерирован один раз и завёрнут через `safeStorage` (DPAPI на Windows, Keychain на macOS). Рядом `root-key.bin` (завёрнутый корневой ключ) и `device.json` (id устройства, имя, счётчик записей `seq` — понадобится для защиты от отката при синхронизации). Заголовок контейнера читается без ключа (`readMeta`) и при этом привязан к шифротексту через AAD. Старый `config.json` от electron-store мигрируется при первом запуске и удаляется **только** после успешного чтения vault обратно с диска.

Корневой ключ переносится на второе устройство строкой `ownssh-pair-v1:…` (шестерёнка в сайдбаре → Sync). Приём чужого ключа перешифровывает локальные данные под него, а не стирает их. Ничто нечитаемое не затирается: если `root-key.bin` или `vault.bin` не открылись, они переименовываются в `*.unreadable-<ts>`, приложение стартует с пустым списком и лечится повторным приёмом ключа с другого устройства.

**Синхронизация.** Серверы хранятся не списком, а записями: у каждой `updatedAt` + `updatedBy` (id устройства), удаление — обычная запись с `deleted` (надгробие живёт 90 дней). Слияние — last-write-wins по паре `(updatedAt, updatedBy)`, поэтому оно коммутативно и идемпотентно: порядок прихода файлов не важен, повторный синк ничего не меняет. Часы монотонны относительно виденного (`nextTimestamp`), так что отставшие часы одной машины не ломают порядок.

Обмен идёт через каталог на любом сервере из списка (`sync.target`): **каждое устройство пишет только свой файл** `<deviceId>.ovault` и читает чужие — конфликтов записи не существует, локи не нужны. В файл кладётся уже слитое состояние целиком, поэтому любой файл — полный снимок. Формат тот же контейнер, что у vault, но на подключе `sync-file`; открытый заголовок позволяет отвергнуть откат по `seq` до расшифровки.

`privateKeyPath` и `passphrase` **никогда не уезжают** — они в `vault.secrets` и подмешиваются при чтении (`toServers`). На другом устройстве у сервера просто не будет пути к ключу.

**Горячие клавиши.** `Ctrl+Shift+E` (на macOS `Cmd+Shift+E`) открывает парную вкладку того же сервера в сплите справа: из SSH — SFTP, из SFTP — терминал. Обработчик висит на `window` в `App.tsx` и работает по активной панели; `Terminal.tsx` дополнительно возвращает `false` из `attachCustomKeyEventHandler`, иначе shell получил бы это как обычный `Ctrl+E`. Пространство `Ctrl+Shift+*` выбрано потому, что терминал не может выразить его отдельно от `Ctrl+*` — перехват ничего не отнимает у shell.

**Содержимое вкладок не живёт в дереве панелей.** Сплит, закрытие панели или перенос вкладки меняют форму дерева, лист превращается в сплит — и React размонтирует всё поддерево вместе с терминалом, обрывая SSH-сессию. Поэтому `App` рендерит `Terminal`/`SftpView` через `createPortal` в постоянные контейнеры из `tab-surfaces.ts` (ключ — id вкладки), а `LeafView` только «усыновляет» нужные контейнеры в свой хост и переключает им `display`. `PaneLayout` сам по себе никакого содержимого вкладок не рендерит. Следствие, о которое легко споткнуться: React-события из портала всплывают в `App`, а не в панель, поэтому активация панели по клику внутри терминала сделана нативным слушателем на хосте.

**Host key.** Любое подключение проходит `hostVerifier` из `known-hosts.ts`: отпечаток SHA-256 сверяется с `known_hosts.json` в userData. Незнакомый или изменившийся ключ → main шлёт `ssh:hostKeyPrompt` в renderer и ждёт ответа (таймаут 2 мин → отказ). Параллельные подключения к одному хосту коалесцируются в один промпт. Нет окна — отказ, не молчаливое доверие.

### IPC-каналы

| Канал | Тип | Что делает |
|---|---|---|
| `servers:list` / `:save` / `:delete` | invoke | CRUD через electron-store |
| `ssh:connect` / `:connectWithPassword` | invoke | новая shell-сессия (+ начальный размер pty) → `SshConnectResult` |
| `ssh:disconnect` | invoke | закрыть сессию |
| `ssh:input` / `ssh:resize` | send | ввод и размер терминала |
| `ssh:data` / `ssh:close` | main→renderer | вывод сессии, закрытие |
| `sync:state` / `sync:setTarget` / `sync:now` | invoke | статус, выбор сервера-почтового-ящика, ручной запуск цикла |
| `servers:changed` | main→renderer | список изменился после синхронизации — перечитать |
| `sync:device` | invoke | идентичность этого устройства (`DeviceInfo`) |
| `sync:pairingCode` | invoke | одноразовая строка с корневым ключом для второго устройства |
| `sync:adopt` | invoke | принять ключ из строки: локальные данные перешифровываются под него |
| `ssh:hostKeyPrompt` | main→renderer | запрос решения по host key (`HostKeyRequest`) |
| `ssh:hostKeyResponse` | invoke | ответ пользователя (promptId, trust) |
| `ssh:knownHosts` / `ssh:forgetHost` | invoke | просмотр и удаление доверенных ключей (UI пока нет) |
| `sftp:homeDir/stat/list/download/upload/mkdir/delete/rename` | invoke | операции через пул; `delete` рекурсивный (каталог удаляется со всем содержимым, симлинки через `lstat` не разыменовываются) |
| `sftp:startDrag` | invoke | скачать во временную папку и отдать в ОС (иконка `assets/file-icon.png`) |
| `sftp:uploadWithProgress` | invoke | файл или папка рекурсивно, прогресс через `sftp:uploadProgress` |
| `file:open` / `:uploadAtomic` / `:stopWatch` | invoke | открыть удалённый файл локально, залить обратно, снять слежку |
| `file:changed` | main→renderer | локальный файл изменился, предложить заливку |

### Модель данных

```ts
ServerConfig { id, name, host, port, username, authType: 'password'|'key',
               password?, privateKeyPath?, passphrase?, initialPath?, color?, group?,
               createdAt, updatedAt }

PaneNode = LeafPane { type:'leaf', id, tabs: Tab[], activeTabId }
         | SplitPane { type:'split', id, direction:'h'|'v', ratio, first, second }
Tab      { id, serverId, type:'terminal'|'sftp', sessionId? }
```

Дерево панелей живёт только в памяти — раскладка **не сохраняется** между запусками. Серверы лежат в electron-store, доверенные host key — в `known_hosts.json` рядом с ним.

## Соглашения кода

- Без точек с запятой, одинарные кавычки, отступ 2 пробела.
- Компоненты — `export default function Name()`, стрелочные хелперы рядом в том же файле.
- Стили: **всё повторяющееся — классом в `styles.css`** (`.btn`, `.tab`, `.ctx-item`, `.modal`, `.sftp-entry`, `.server-item`), inline `style={{}}` — только для динамики (цвет сервера через `--tab-color`) и одноразовой раскладки. Токены: цвета `--bg --bg2 --bg3 --surface --surface2 --border --border-soft --text --text-mid --text-dim --accent --accent-hi --accent2 --green --red --yellow --cyan`, шрифты `--font-ui` / `--font-mono`, форма `--r-sm/md/lg`, тени `--shadow-sm/md/lg`, `--ring`, `--ease`. Новые цвета, радиусы и тени вводить только через токены.
- Моноширинный шрифт (`--font-mono`) — для всего технического: хосты, пути, отпечатки, размеры, время. Числовые колонки — `font-variant-numeric: tabular-nums`.
- Состояние — только React-хуки, никаких Redux/zustand/immer.
- Колбэки ssh2 всегда оборачиваются в `new Promise` в main-процессе.
- Комментарии на английском, секции — `// ---- Section ----`.
- Иконки — эмодзи в списках/меню, inline SVG для UI-кнопок.

## Инварианты и грабли (важно перед правками)

1. **Соединение создаётся только через `ssh-config.ts`.** `buildConnectConfig`/`connect` — единственное место, где задаются host key, таймауты, keepalive, keyboard-interactive, passphrase и разворачивание `~`. Не писать второй ConnectConfig нигде.
2. **Новая SFTP-операция = `withSftp(server, sftp => ...)`** из `ssh-pool.ts`, а не свой `new Client()`. Иначе теряются пул, ретрай и единая конфигурация.
3. **`window.api.on*` возвращает функцию отписки** — её обязан вызвать cleanup эффекта. `removeAllListeners` не использовать никогда: на одном канале сидят все панели сразу.
4. Неактивные вкладки **остаются смонтированными** (`display: none`) — соединения при переключении вкладок не рвутся, xterm не пересоздаётся. Никогда не рендерь содержимое вкладки внутри `PaneLayout`: любая перестройка дерева размонтирует её и убьёт сессию (см. `tab-surfaces.ts`). Новый тип вкладки добавляется в портал в `App.tsx`.
5. **Размер pty.** `ssh-manager` держит последний размер по `sessionId` и применяет его при создании shell — pty, оставшийся на дефолтных 80×24, ломает полноэкранные программы (btop, htop, vim). Замер делается **до** подключения и после `document.fonts.ready`, потому что размер ячейки зависит от шрифта. Повторно слать тот же размер нельзя: сервер получает SIGWINCH, шелл перерисовывает приглашение, и в терминале появляется дубль промпта — поэтому дедупликация стоит и в `Terminal.tsx`, и в `resizeSSH`. Текущий размер видно в шапке вкладки.
6. **Стартовая папка** (`ServerConfig.initialPath`) применяется в двух местах: shell получает `cd '<path>' && clear`, SFTP-панель стартует с этого пути вместо `realpath('.')`.
7. Добавляешь метод в `window.api` — правь **три** места: `preload.ts`, `global.d.ts`, `ipcMain` в `index.ts`. Типы не выводятся автоматически.
8. `f.path` у File-объектов при дропе — Electron-only API, объявлен в `vite-env.d.ts`, в Electron 32+ его нет (см. Фазу 4 плана).
9. Промпт host key блокирует подключение до ответа. В автоматических сценариях (будущий синк) это надо учитывать: неизвестный ключ = зависший коннект до таймаута.
10. Секреты идут только через `store.ts` → `vault.ts`. Не добавляй новых `electron-store`, `fs.writeFile` с паролями и прочего в обход — корневой ключ станет общим для устройств в Фазе 2, и всё, что мимо vault, синхронизировано не будет.

## Что дальше

[plan.md](plan.md): Фаза 1 — настоящее шифрование локального хранилища, Фазы 2–3 — синхронизация с macOS-устройством через E2EE-контейнер, Фаза 4 — апгрейд Electron и mac-сборка.
