# Сессия 2026-12-07

## Диагностика и фикс Rust v2 (`VoiceTypeStudio.exe`)

- При запуске `D:\VoiceTypeStudio.exe` (Rust v2) приложение при отсутствии ONNX-модели скачивало `.tar.bz2`, но падало на распаковке: встроенный `tar.exe` в Windows завершался с `unable to run program "bzip2 -d"`, после чего программа молча выходила (`exit(1)`).
- ONNX-модель (`model.int8.onnx` и `tokens.txt`) распакована вручную в `C:\gigaam_cache\sherpa-onnx-nemo-ctc-punct-giga-am-v3-russian-2025-12-16` (подтверждено, что `D:\VoiceTypeStudio.exe` работает и видит актуальную модель).
- В `origin/main` запушены коммиты `13eb2eb` и `8e5b263`:
  - `v2/src/model_dl.rs`: распаковка `.tar.bz2` в памяти/внутри процесса на чистом Rust (`bzip2-rs` + `tar`) без `tar.exe`/`bzip2`; скачивание через `.part` с предварительным удалением устаревшего архива.
  - `v2/src/main.rs`: фатальные ошибки скачивания/загрузки модели теперь выводятся через `MessageBoxW` вместо молчаливого выхода.
  - `v2/Cargo.toml`: добавлены зависимости `bzip2-rs` и `tar`.
- На другом ПК (где установлен Rust) нужно выполнить `git pull`, затем в `v2` запустить `cargo build --release` и закоммитить обновлённый `Cargo.lock`.

## Офлайн-установка Rust на этот ПК

- На текущей машине нет Rust (`cargo`/`rustc`), MSVC Build Tools (`vswhere`/`cl.exe`/`link.exe`) и Windows SDK; интернет мобильный.
- План пользователя: скачать на другом ПК с быстрым интернетом и перенести сюда:
  1. Офлайн-установщик Rust `.msi` для `x86_64-pc-windows-msvc` (Rust Standalone Installers).
  2. Офлайн-пакет VS C++ Build Tools через `vs_buildtools.exe --layout ... --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --lang en-US`.
  3. Кэш зависимостей `%USERPROFILE%\.cargo` (для сборки без скачивания крейтов).

## Прочее окружение

- Локальный гейт `.githooks/` (`dual-review.ps1`, `pre-push`) обновлён по образцу `excicon-site` (Antigravity + Codex, без Claude).
- Старые локальные коммиты убраны из `main`; резервная копия сохранена в локальной ветке `backup-before-cleanup-20261207`.


## Вечерняя сессия — релиз VoiceType Studio 2.0.0 (Rust + Tauri v2 + ONNX)

- **Опубликован релиз `v2.0.0` (Latest):** https://github.com/maslovserg-hub/voicetype-studio/releases/tag/v2.0.0 (`VoiceTypeStudio_release.zip` ~12.2 МБ, `VoiceTypeStudio_update.zip`, `deps.txt`, `VoiceTypeStudio.exe`). Совместим с `tools/VoiceTypeStudio-Update.bat` для обновления с v1.
- **Диктовка (Ветка 1):** ровный пословный ввод через Clipboard + `Ctrl+V` + `VK_SPACE` (`v2/src/win_input.rs`) — решает гонку буфера в Electron/Codex, проблему съеденных пробелов в Microsoft Word (Smart Cut and Paste) и срабатывания Punto Switcher; сохраняет/восстанавливает все форматы буфера (скриншоты, файлы, HTML, текст).
- **Транскриптор и Настройки (Ветка 2):** добавлены выбор языка (`Русский` на GigaAM / `Другой язык` на Yandex SpeechKit `v2/src/speechkit.rs`), кнопка «Перевести», DeepSeek для саммари и перевода (с автофоллбэком на DeepSeek), Настройки разбиты по понятным разделам с подсказками; иконка `ⓘ` убрана из шапки («О программе» только в трее).
- **Живые субтитры (Ветка 3):** отдельное компактное окно поверх окон (`v2/ui/subtitles.html`) с фирменной иконкой `v2/icons/live_subtitles.png` из `assets/live_subtitles.ico`; двусторонний перевод созвонов (Собеседник: WASAPI loopback → Deepgram → DeepSeek; Вы: микрофон с EchoGate → GigaAM → DeepSeek), шапка в 1 строку с SVG-шестерёнкой и проверкой готовности сервисов, плавное пословное проявление текста, умный автоскролл с кнопкой `↓`, тёмные скроллбары с `cursor: default`.
- **Окружение:** обновлён `%APPDATA%\VoiceTypeStudio\VoiceTypeStudio.exe` до `v2.0.0`, удалена старая отдельная программа `C:\Users\Сергей\AppData\Local\LiveSubtitles` и её ярлык из «Пуска».
- **Коммиты в `origin/main`:** `e9c1d7c`, `92380c0`, `396b12f` (10/10 Rust unit-тестов зелёные).
- **Решение по Помощнику коуча (Coach Assistant):** в VoiceType Studio его НЕ добавляем — это будет отдельная программа. Основной функционал VoiceType Studio 2.0.0 полностью завершён.
- **Идея на следующую сессию:** провести полноценное исследование рынка (`niche-validator`) — спрос, конкуренты, каналы продаж и формат монетизации VoiceType Studio 2.0 (ориентир: разовая продажа 990–1 990 ₽ для РФ-рынка на Windows).
