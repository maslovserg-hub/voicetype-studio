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
