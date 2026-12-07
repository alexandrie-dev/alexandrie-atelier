# Alexandrie Atelier

Atelier состоит из движка `hoh` и окна `hoh-desktop` на Tauri. Окно работает с сессиями по одному протоколу. Исполнители подключаются как плагины. Движок и окно собираются из одного checkout, каждый со своим `Cargo.lock`.

## Сборка на Linux

На Ubuntu 24.04 (amd64) установите системные инструменты и библиотеки:

```bash
sudo apt install build-essential libwebkit2gtk-4.1-dev python3-yaml libseccomp2
```

Для Rust нужен rustup с версией из [rust-toolchain.toml](rust-toolchain.toml). Для интерфейса установите Node.js 22.13 или новее и pnpm 12.21.0. pnpm должен запускаться с пустым `HOME`, поэтому для Corepack укажите путь к уже установленному бинарнику pnpm через `HOH_PNPM`.

```bash
scripts/build-linux.sh prepare
scripts/build-linux.sh build
```

`prepare` один раз привязывает установленные `node` и `pnpm` из `PATH` и готовит оба кэша Cargo и кэш pnpm. Для явного выбора бинарников используйте `HOH_NODE` и `HOH_PNPM`. Это этап с доступом к репозиториям зависимостей. Повторите его после изменения lockfile или когда аудиту UI исполнилось 24 часа. Отчёты подготовки сохраняются в `ui/.supply-cache/`.

`build` собирает интерфейс, движок и окно офлайн с зафиксированными зависимостями. Результат находится в `target/engine/release/` и `target/desktop/release/`. На машине с отдельным диском можно задать `HOH_BUILD_DIR` абсолютным путём. Для проверки типов, unit-тестов и браузерной приёмки интерфейса установите Chrome и выполните `scripts/build-linux.sh check`.

## Сборка на macOS Apple Silicon

Установите Xcode Command Line Tools (`xcode-select --install`), Python 3 и rustup.
Rustup подберёт версию Rust из [rust-toolchain.toml](rust-toolchain.toml).
Распакуйте архив интерфейса из той же ревизии в корень checkout, чтобы
появился `ui/dist/index.html`. Интерфейс можно подготовить на Linux командой
`bash ui/scripts/build.sh` после `scripts/build-linux.sh prepare`.

На Mac выполните из корня checkout:

```sh
cargo fetch --locked --target aarch64-apple-darwin
cargo fetch --locked --target aarch64-apple-darwin --manifest-path apps/hoh-desktop/Cargo.toml
python3 scripts/build-desktop.py --build-dir target/macos
```

Обе команды `cargo fetch` подготавливают зависимости. Сборка использует эти
кэши офлайн и создаёт `target/macos/HoH-macos-arm64.zip`. Распакуйте архив и
откройте `Atelier.app` в Finder. Внутри приложения есть движок и локальная подпись
для разработки. На Mac включён профиль внешних исполнителей. Для работы с
Codex установите или обновите полный пакет CLI и перезапустите Atelier.

```sh
curl -fsSL https://chatgpt.com/codex/install.sh | sh
"$HOME/.local/bin/codex" login
```

Codex запускает `codex-code-mode-host` из своей установки. Если вы
указываете путь к CLI вручную, используйте бинарник из полного пакета.
При кросс-сборке из Linux используйте линковщик Mach-O LLVM LLD с SDK macOS.
Упаковщик проверяет, что в обоих исполняемых файлах пути к динамическим
библиотекам уникальны. Проверьте запуск в Finder и работу команд по
[сценарию приёмки на Apple Silicon](docs/macos-smoke.md).

## Сборка для Windows x86-64

Установите Python 3, rustup и Visual Studio Build Tools с компонентом
Desktop development with C++. Подготовьте интерфейс на Linux командой
`bash ui/scripts/build.sh` после `scripts/build-linux.sh prepare` и скопируйте
`ui/dist` из той же ревизии в checkout на Windows. Для запуска нужен
[Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/#download).

Подготовьте зависимости и соберите архив из корня checkout на Windows.

```powershell
cargo fetch --locked --target x86_64-pc-windows-msvc
cargo fetch --locked --target x86_64-pc-windows-msvc --manifest-path apps/hoh-desktop/Cargo.toml
py -3 scripts/build-desktop.py --release --target x86_64-pc-windows-msvc --build-dir target/windows
```

Архив `target/windows/HoH-windows-x86_64.zip` содержит окно и движок.

## Релизы и обновления

Если вы установили HoH 0.0.1 до переезда репозитория, закройте приложение и
один раз установите новый архив из [релизов Alexandrie Atelier](https://github.com/alexandrie-dev/alexandrie-atelier/releases).
Старая сборка ищет обновления по прежнему адресу. Новая установка использует
тот же каталог данных `local.hoh.desktop`, где хранятся чаты и настройки.

На Linux и macOS Atelier проверяет обновления в GitHub Releases при запуске и
каждые шесть часов, пока приложение открыто. Если есть более новая версия
для ОС и архитектуры, Atelier покажет уведомление. Кнопка **Update** рядом с
**Settings** внизу боковой панели открывает проверку версии и ссылку на
GitHub Releases. По кнопке **Install and restart** Atelier скачивает архив, сверяет его размер и
SHA-256 из GitHub, заменяет окно вместе с движком и перезапускается.
Обновление завершается после запуска движка и готовности интерфейса.
При сбое Atelier восстанавливает предыдущую версию.

На Apple Silicon Atelier предлагает установить из приложения следующие выпуски
macOS Preview, включая новые ревизии той же версии. Если доступен более новый
совместимый стабильный выпуск, он имеет приоритет. Если установленная сборка
ещё показывает **Open macOS Preview**, установите один раз новый Preview из
GitHub Releases, чтобы включить обновление из приложения.

После прерванного обновления следующий запуск также восстанавливает прежнюю
версию автоматически. Если запуск всё ещё завершается ошибкой восстановления,
не перемещайте и не удаляйте файлы установки. Если `hoh-desktop` запускается,
повторите безопасное восстановление командой `hoh-desktop --hoh-recover-update`.
Если новый `hoh-desktop` не запускается, закройте Atelier и откройте папку,
содержащую каталог `app` (Linux) или `Atelier.app` (macOS). На Linux запустите
`./hoh-recover-update`. На macOS для каждого приложения создаётся отдельный
скрытый файл `.hoh-…-recover-update`. Скрипт запускает сохранённый
`hoh-desktop`, который проверяет журнал и атомарно возвращает предыдущую версию.
Atelier сохраняет вытесненную копию в каталоге `.hoh-retired-*`, если в ней есть
файлы, принадлежность которых к выпущенному пакету нельзя подтвердить.
Helper не заменяет и не удаляет файлы вручную. Если его нет или проверка не
подтверждает подходящий backup, оставьте папку установки без изменений и
приложите сообщение об ошибке при обращении за помощью. Для доступа к закрытому
репозиторию выполните `gh auth login --hostname github.com` на компьютере с Atelier.

Atelier держит одно окно на пользователя. Повторный запуск завершается, пока окно
открыто или Atelier перезапускается после обновления.

На Linux распакуйте архив релиза и запустите `hoh-desktop` из распакованной
папки. На Mac откройте DMG или распакуйте ZIP и переместите `Atelier.app` в
папку «Программы». Чтобы заменить раннюю сборку `HoH.app`, уберите её из
«Программ». Atelier продолжит использовать данные в `local.hoh.desktop`.
Папка установки должна быть доступна пользователю на запись.
Для архивов Linux нужны системные `curl` и `zstd` (`sudo apt install curl zstd`).

Если на Wayland монитор подключён к NVIDIA, а в компьютере есть AMD с драйвером
`amdgpu`, при наборе на главной с карточками буквы могут появляться с задержкой.
В этом случае можно запустить распакованный релиз через скрипт из репозитория.
Укажите узел AMD из `/dev/dri/by-path/` и путь к окну Atelier.

```bash
amd_node=/dev/dri/by-path/pci-0000:10:00.0-render  # подставьте PCI-адрес своей AMD
scripts/wayland-mesa/launch "$amd_node" ./HoH-linux-x86_64/hoh-desktop
```

Скрипт выбирает Mesa для WebKitGTK и передаёт готовые кадры композитору через
общую память. Движок и агенты получают исходное графическое окружение.
Храните файлы `launch` и `engine` вместе. При запуске через X11, недоступном
устройстве или явно заданном рендерере скрипт использует обычный режим Atelier.

На Windows распакуйте весь архив `HoH-windows-x86_64.zip` и откройте
`hoh-desktop.exe` из папки с `hoh.exe`. Для обновления закройте Atelier,
скачайте новый архив из GitHub Releases и распакуйте его в новую папку.
Чаты и настройки хранятся в каталоге данных приложения `local.hoh.desktop`.

Windows Preview использует установленные внешние CLI. Обновления ставятся вручную.
В Windows Preview пока недоступны встроенный исполнитель, Git-панель, нативные
предпросмотры файлов и вставка изображений из системного буфера обмена.

Выпуск собирается локально. Обновите версию в
[`tauri.conf.json`](apps/hoh-desktop/tauri.conf.json),
[`Cargo.toml`](apps/hoh-desktop/Cargo.toml) и
[`Cargo.lock`](apps/hoh-desktop/Cargo.lock) окна. Соберите интерфейс, движок и
окно из той же ревизии. На Linux после подготовки зависимостей используйте:

```bash
bash ui/scripts/build.sh
python3 scripts/build-desktop.py --release --build-dir target/release-linux
```

На Apple Silicon с готовым `ui/dist` и кэшем Cargo из инструкции выше можно
собрать архив с локальной подписью для проверки:

```bash
python3 scripts/build-desktop.py --release --build-dir target/release-macos
```

Для macOS Preview добавьте `--preview-tag` с полным тегом GitHub Release,
например `--preview-tag v0.1.1-macos-preview.3`. Упаковщик запишет ревизию
в подписанный пакет, чтобы Atelier мог обнаруживать последующие ревизии
той же версии приложения.

Для публичного выпуска macOS подпишите `Atelier.app` и вложенные исполняемые
файлы сертификатом Developer ID Application и пройдите
[нотаризацию Apple](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution).

Создайте GitHub Release с тегом этой версии, например `v0.1.0`. Используйте
исходные имена архивов для вашей платформы — `HoH-linux-x86_64.tar.zst`,
`HoH-linux-aarch64.tar.zst`, `HoH-macos-arm64.zip` или `HoH-windows-x86_64.zip`.
Опубликуйте выпуск как `Latest` после загрузки всех готовых архивов. По умолчанию сборка читает релизы
`alexandrie-dev/alexandrie-atelier`. Для отдельного репозитория с артефактами
задайте `HOH_RELEASE_REPOSITORY=owner/repo` при сборке окна.

## Запуск

В графической сессии разработки запустите окно с собранным движком:

```bash
"${HOH_BUILD_DIR:-target}/desktop/release/hoh-desktop"
```

Окно хранит настройки, журнал и данные движка в каталогах приложения `local.hoh.desktop`. Команда использует данные текущей графической сессии. Для приёмки задайте отдельные HOME и XDG-каталоги, отдельную шину без активации пользовательских служб и отключите звук. На общем хосте проводите приёмку с одним Xvfb под общим `flock`. Для реальных Claude и Codex нужны соответствующие авторизованные CLI.

- [Конфигурация окна и запуск движка](apps/hoh-desktop/PORT_NOTES.md)
- [Зависимости и проверка поставки UI](docs/ts/DEPS.md)

### Профиль внешних агентов

На Linux для запуска окна с внешними агентами задайте `HOH_WINDOW_PROFILE=window-external`.
В новом чате можно выбрать установленный Codex, Claude или Pi. Профиль использует
общее хранилище чатов и загружает настройки исполнителей из своего каталога. В
стандартном профиле Linux `window` также доступен встроенный агент.

### Pi Agent

Установите CLI Pi с Node.js 22.19 или новее. Если Pi уже установлен, сразу
откройте **Settings → Providers → Pi Agent → Configure Pi** в Atelier.

```sh
npm install -g @earendil-works/pi-coding-agent
```

- **API key** — выберите провайдера и сохраните ключ. Для своего сервера
  выберите **Other provider…** и задайте ему идентификатор. Atelier хранит ключ
  в файле Pi `auth.json`. Здесь же ключ можно заменить или удалить.
- **Custom models** — для своего сервера выберите тот же идентификатор,
  введите ID модели, базовый URL и формат API. Можно добавить несколько моделей
  и менять их независимо. Для встроенного провайдера Pi загружает каталог после
  сохранения ключа.
- **Defaults** — выберите стартовую модель, уровень рассуждения и автоматическое
  сжатие контекста. После сохранения Atelier обновляет список моделей в чате.

Настройки общие с терминальным Pi. Обычно они лежат в `~/.pi/agent`.
Если задан `PI_CODING_AGENT_DIR`, окно показывает каталог этого профиля.

При запуске из меню приложений Linux или из Finder на macOS Atelier ищет CLI
в каталогах из `PATH`, в выбранной установке nvm и в стандартных каталогах установки. Для nvm окно читает
`alias/default` в `$NVM_DIR` или `~/.nvm`. Pi также можно установить в
`~/.pi/agent/bin`.

В новом чате выберите модель **Pi Agent** и режим **Full access** в меню
разрешений. Atelier проверяет готовность Pi через RPC. Минимальная версия
Pi CLI 1.6.1 исправляет зависания на больших сообщениях с вложениями.
Pi выполняет команды с правами пользователя. Запуски из Atelier отключают расширения
и MCP-серверы Pi, игнорируют настройки проекта, требующие доверия, и сохраняют
нативные сессии в профиле Atelier.

### Kimi Code CLI

Установите [Kimi Code CLI](https://www.kimi.com/code/docs/en/kimi-code-cli/)
и выполните `kimi login` в терминале. Если HoH уже открыт, обновите состояние
**Kimi Code** в настройках провайдеров.

Выберите **Kimi Code** в меню моделей и явно выберите **Full access** в меню
разрешений. Kimi выполняет команды с правами пользователя и использует
автоматический режим разрешений CLI. С Kimi Code CLI 2.7 и новее HoH показывает
настроенные в CLI модели уже в новом чате. Модель можно менять между ходами
в той же беседе. С версии 2.5.3 работает запуск с моделью по умолчанию и
возобновление нативных сессий через ACP.

Если квота исчерпана, HoH покажет предупреждение в чате и время сброса, когда
его сообщает Kimi. Остаток квоты подписки доступен в **Usage → Limits**.

## Лицензия

Права на оригинальный код и материалы HoH принадлежат Alexandrie.
Условия приведены в [LICENSE](LICENSE). Сторонние компоненты сохраняют
свои лицензии и уведомления. См. [NOTICE](NOTICE) и [ui/NOTICE.md](ui/NOTICE.md).
