# Сессия 2026-12-16 — v2.0.5, локальные субтитры, Google Translate, упаковка для EXCICON

## Что сделано сегодня
1. **Локальное распознавание собеседника в Живых субтитрах (`v2/src/live_subtitles.rs`, `main.rs`, `ui/subtitles.html`)**:
   - Добавлен переключатель **«Локально (GigaAM v4)» / «Облако (Deepgram)»** (`#partner-asr`).
   - Для RU/EN поток собеседника (WASAPI loopback) распознаётся локально на `GigaAM v4` без Deepgram-ключа.
2. **GigaAM v4 по умолчанию и фильтр галлюцинации (`v2/src/settings.rs`, `text_clean.rs`, `main.rs`)**:
   - `AsrModel::default()` переключён на `V4`.
   - Для `v4` на коротких отрезках (< 1.2 с) отфильтровывается фантомное `Okay.` / `Ok.`.
3. **Бесплатный перевод через Google Translate без API-ключей (`v2/src/summarizer.rs`, `live_subtitles.rs`, `ui/subtitles.html`)**:
   - Если ключ DeepSeek не задан, и Живые субтитры, и кнопка «Перевести» в Транскрипторе автоматически переводят через `translate.googleapis.com`.
4. **Чистка интерфейса и выбор горячей клавиши (`v2/ui/index.html`, `hotkey.rs`, `settings.rs`, `main.rs`)**:
   - Убраны «Саммари» и выбор LLM-провайдеров; оставлена кнопка «Перевести» и единое поле DeepSeek (опционально).
   - Добавлен выбор горячей клавиши диктовки (по умолчанию `Правый Ctrl`), применяется без перезапуска.
5. **Упаковка для Клуба EXCICON и `niche-validator`**:
   - Проведён полный `niche-validator` (`niche-reports/reports/2026-12-15-voicetype-studio-excicon/REPORT.md`, вердикт ⚠️ ГРАНИЦА: продавать за $5 через рекламу невыгодно, идеально как подарок Клубу EXCICON и бонус ДПО/Школы).
   - Собран архив `dist_release/VoiceTypeStudio_v2.0.5_EXCICON.zip` (`VoiceTypeStudio.exe` + `ИНСТРУКЦИЯ.txt`) и текст анонса `dist_release/EXCICON_NewYear_Gift_Post.md`.

## План на следующую сессию
1. **Свободная запись горячей клавиши / комбинации** в Настройках (с защитой от одиночных букв/пробела + кнопка «Сбросить на Правый Ctrl»).
2. **Новый дизайн окна первой загрузки модели** в современном тёмном стиле v2.
3. **Почистить вкладку «Настройки»**: убрать лишние старые поля (включая `Yandex SpeechKit` и всё ненужное).
4. **Фильтр галлюцинации `Okay.` / `Ok.` в Живых субтитрах** (`v2/src/live_subtitles.rs`): применить `text_clean::is_ghost_hallucination` к коротким фрагментам (< 1.2 с) в каналах «Собеседник» и «Вы».


## Доработки подарочной версии (сессия 2, 2026-12-16)
- **Полная версия сохранена в Git под тегом `v2.0.5-full`** (`58795ae`): включает выбор моделей v3/v4, поля API-ключей (Deepgram, DeepSeek) и выбор языков в Живых субтитрах; весь Rust-бэкенд для них сохранён нетронутым.
- **Окно первой загрузки модели (`v2/src/dl_splash.rs`, `model_dl.rs`)**: нативное тёмное скруглённое Win32-окно в стиле v2 с оранжевым прогресс-баром, реальными процентами/МБ, этапами проверки SHA-256 и распаковки.
- **Свободная запись горячих клавиш (`v2/src/hotkey.rs`, `main.rs`, `ui/index.html`)**: поддержка одиночных клавиш и любых комбинаций (`Ctrl+Shift`, `Alt+Shift`, `Win+…`, `Alt+Space`), живое превью зажатых клавиш, защита от одиночных букв/цифр/пробела; убрана лишняя кнопка «Сбросить».
- **Чистые Настройки и Живые субтитры для подарка (`v2/ui/index.html`, `ui/subtitles.html`)**: убран выбор модели (`GigaAM v4` всегда по умолчанию), убраны `Yandex SpeechKit`, `Deepgram` и `DeepSeek` из UI, добавлена кнопка **«Обзор…»** для папки загрузок; в Живых субтитрах оставлен компактный режим `RU ↔ EN`.
- **Бесплатный перевод MyMemory + fallback Google (`v2/src/summarizer.rs`, `live_subtitles.rs`, `ui/subtitles.html`)**: MyMemory используется основным (работает с VPN и без ключей), Google — запасным; индикатор перевода в Живых субтитрах показывает реальный статус (зелёный `MyMemory`/`Google` или красный `Перевод недоступен` с причиной при наведении).
- **Фильтр галлюцинаций (`v2/src/text_clean.rs`, `live_subtitles.rs`)**: расширен (`okay`, `ok`, `oh`, `ohh`, `uh`, `um`, `ah`, `hmm`, `mm`) и применён к коротким фрагментам (< 1.2 с) в Живых субтитрах.
- **Проверка**: `cargo test` (20 passed, 0 failed) + `cargo build --release` (0 warnings).

## Финальные штрихи и релиз v2.0.5 (EXCICON)
- **Горячая клавиша (`v2/ui/index.html`)**: заменён рекордер на чистый выпадающий список из 10 бесконфликтных вариантов (`Правый Ctrl`, `Правый Alt`, `Ctrl+Пробел`, `Alt+Пробел`, `Ctrl+Shift`, `Alt+Shift`, `F8`, `F9`, `F10`, `Insert`; без `CapsLock`).
- **Брендинг EXCICON (`v2/ui/index.html`)**: карточка «О программе» обновлена под GigaAM v4 (RU + EN), убран дубль про субтитры, добавлен фирменный логотип `EXCICON` по бренд-буку `excicon.ru/brand/` (`font-weight: 700`, золотая `I` `#EAA93B`) и подпись «Специальный выпуск для Клуба и Школы EXCICON».
- **Ускорение Живых субтитров (`v2/src/live_subtitles.rs`, `ui/subtitles.html`)**: `worker_lock` отпускается сразу после ASR до HTTP-перевода; оригинал выводится мгновенно (0 мс ожидания), перевод дорисовывается под ним по `id`; фильтр фантомных `Ohh.`/`Okay.`/`Hmm.` применяется без ограничения по длительности буфера.
- **Фильтр паузовых галлюцинаций в диктовке (`v2/src/text_clean.rs`)**: `RE_GHOST_SENTENCE` вырезает фантомные отдельные предложения `Да.` / `Okay.` / `Ok.` / `Ohh.` / `Hmm.` после `.`/`!`/`?`/`…`, не трогая намеренные «Да.» и «Да, конечно».
- **Архив и релизы на GitHub**:
  - `dist_release/VoiceTypeStudio_v2.0.5_EXCICON.zip` (внутри `VoiceTypeStudio.exe` + `ИНСТРУКЦИЯ.txt` с честной пометкой про локальную диктовку и онлайн-перевод субтитров).
  - Релиз `v2.0.5` (`VoiceTypeStudio.exe` + `VoiceTypeStudio_v2.0.5_EXCICON.zip`) опубликован в оба репозитория: `maslovserg-hub/voicetype-studio-releases` и `maslovserg-hub/voicetype-studio`.
  - Финальная проверка: `cargo test` (**21 passed, 0 failed**), `cargo build --release` (0 warnings).


## Вечерняя сессия (подарочные материалы и флешка EXCICON)
- **Обновление локального приложения**: заменён `C:\Users\Сергей\AppData\Roaming\VoiceTypeStudio\VoiceTypeStudio.exe` на актуальную сборку `v2.0.5` из GitHub Releases (`34 640 896` байт).
- **Интерактивный HTML-комикс (`dist_release/guide/index.html`)**: 6 сгенерированных 3D-кадров с роботом-маскотом (`comics/panel-1.jpg`–`6.jpg`) и реальными скриншотами интерфейса (`screens/screen-transcriber.png`, `screen-subtitles.png`).
- **Карусель для Telegram / MAX / Instagram (`dist_release/carousel/slide-1.png`–`6.png`)**: full-bleed карточки `1080×1350` с крупной мобильной типографикой и текстами на русском.
- **Два PDF-комикса (6 страниц, 1 кадр на страницу)**:
  - `dist_release/Инструкция_VoiceType_Studio_Online.pdf` — с кликабельной кнопкой скачивания и шагом про распаковку ZIP.
  - `dist_release/VoiceTypeStudio_USB_EXCICON/Инструкция_VoiceType_Studio.pdf` — офлайн-версия для флешки.
- **Автономная папка для флешки (`dist_release/VoiceTypeStudio_USB_EXCICON/`)**: `VoiceTypeStudio.exe` + `Инструкция_VoiceType_Studio.pdf` + готовая модель `GigaAM v4` в `models\sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28\` (подхватывается автоматически без интернета).
