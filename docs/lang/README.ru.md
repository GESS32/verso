<!-- Source: README.md. Change it together with the English original. -->

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../media/verso-lockup-dark.svg">
    <img src="../media/verso-lockup-light.svg" alt="Verso" width="300">
  </picture>
</p>

<h3 align="center">Запускайте ИИ на своём железе.</h3>
<p align="center">Прямо на этом компьютере или с других своих устройств.</p>

<p align="center">
  <a href="#возможности">Возможности</a> · <a href="#установка"><b>Установка</b></a> · <a href="#железо">Железо</a> ·
  <a href="#движки-инструменты-и-агенты">Инструменты</a> · <a href="#помощь">Помощь</a> · <a href="#поддержать-verso">Поддержать</a>
</p>

<p align="center">
  <a href="https://github.com/GESS32/verso/releases/latest"><img src="https://img.shields.io/github/v/release/GESS32/verso?label=station&color=B03B34" alt="Последний выпуск Verso Station"></a>
  <a href="https://github.com/GESS32/verso/releases?q=deck-v&expanded=true"><img src="https://img.shields.io/github/v/release/GESS32/verso?filter=deck-v*&include_prereleases&label=deck&color=B03B34" alt="Последний выпуск Verso Deck"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MPL--2.0-241C1E" alt="Лицензия MPL-2.0"></a>
  <a href="https://buymeacoffee.com/gess32"><img src="https://img.shields.io/badge/Buy_me_a_coffee-FFDD00?logo=buymeacoffee&logoColor=000" alt="Поддержать Verso на Buy Me a Coffee"></a>
</p>

<p align="center"><sub><a href="../../README.md">English</a> · <b>Русский</b> · <a href="README.zh-CN.md">简体中文</a></sub></p>

Verso ставит задачи для локального ИИ и других инструментов в очередь, чтобы все они могли делить одну видеокарту
и процессор.

Допустим, вы общаетесь с локальной моделью и хотите сгенерировать несколько картинок. Если чат и генерация используют
одну видеокарту, Verso выполнит задачи для одного движка подряд, чтобы реже загружать модели заново.
Если для этого придётся остановить движок чата, Verso сначала спросит разрешения.
Задача подождёт, пока вы не ответите в терминале, в окне станции или в Verso Deck.

**Одного компьютера достаточно.** Вместе с Verso Station вы получите Verso CLI. Запускайте `verso` в терминале
на том же компьютере или дайте ИИ-агенту доступ к тем же инструментам. С Мака можно подключиться через Verso Deck.

**Задачи выполняет станция.** Можно закрыть терминал и забрать результат позже, даже с другого устройства.
Задачи, которым не нужна видеокарта, например поиск в интернете или извлечение звука, идут параллельно с остальными.

## Что работает сегодня

Verso Station работает на Ubuntu 24.04 и новее. Пока я проверил одну видеокарту — AMD Radeon RX 9070 XT.
NVIDIA ещё не проверял. Движки и модели вы ставите сами.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../media/how-it-works-dark.svg">
    <img src="../media/how-it-works-light.svg" width="880" alt="Verso CLI и агенты работают на одном компьютере с Verso Station. Мак можно подключить по домашней сети или через Tailscale.">
  </picture>
</p>

## Возможности

<table>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="../media/gpu-sharing-dark.svg">
        <img src="../media/gpu-sharing-light.svg" alt="Шесть задач на RX 9070 XT заняли 118 секунд при шести запусках движков и 49 секунд при двух запусках с очередью Verso.">
      </picture>
      <p><b>Одна видеокарта на несколько движков.</b> Verso планирует очередь так, чтобы реже переключать
      движки: задачи одного движка идут подряд. Если для задачи нужно остановить другой движок, Verso дождётся
      вашего разрешения. На AMD Radeon RX 9070 XT шесть задач вперемешку (три картинки по 0,5 Мп и три вопроса в чате)
      заняли 49 секунд с очередью и 118 секунд по одной — это медиана трёх прогонов каждым способом.
      <a href="../hardware-reports.md#six-jobs-with-the-queue-and-without">Как измеряли</a>.</p>
    </td>
    <td width="50%">
      <img src="../media/deck-run.gif" alt="Verso Deck: выбрать инструмент и файл, следить за ходом, открыть результат">
      <p><b>Запустите задачу с Мака.</b> В строке меню выберите инструмент и файл. В Verso Deck можно следить за
      ходом задачи и открыть результат.</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="../media/window-overview-dark.png">
        <img src="../media/window-overview-light.png" alt="Окно Verso Station, раздел «Обзор»: задача ждёт разрешения сменить движок, работает модель для чата, ниже — очередь и загрузка видеокарты, её памяти и процессора.">
      </picture>
      <p><b>Откройте станцию в окне.</b> На Ubuntu 26.04 и новее <a href="../window.md">окно</a> показывает, что работает,
      что ждёт вашего ответа и насколько загружен компьютер. Запускайте и останавливайте движки, включайте инструменты
      и подключайте другие устройства.</p>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="../media/window-files-dark.png">
        <img src="../media/window-files-light.png" alt="Окно Verso Station, раздел «Файлы»: чан с водой, колокол, молот и наковальня, которые нарисовала станция.">
      </picture>
      <p><b>Все результаты в одном месте.</b> Смотрите картинки, видео и тексты, слушайте звук, скачивайте и удаляйте файлы
      и решайте, как долго станция их хранит.</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="../media/manifest-to-form.png" alt="Слева манифест инструмента, справа форма, которую по нему построил Verso Deck">
      <p><b>Напишите свой инструмент.</b> Опишите скрипт, HTTP-сервис или workflow ComfyUI в <code>verso.json</code>.
      По этому файлу клиенты построят форму. По умолчанию Verso Station запускает скрипты в песочнице.</p>
    </td>
    <td width="50%">
      <img src="../media/agents.gif" alt="ИИ-агент в терминале ищет в интернете через станцию">
      <p><b>Дайте агенту доступ к инструментам.</b> Подключите Claude Code, Codex, OpenCode или pi к станции через MCP.
      Агент сможет и дальше пользоваться своей моделью. Или поставьте <a href="../coding-agents.md#the-skill">скилл
      <code>verso</code></a>: он научит агента пользоваться станцией через терминал.</p>
    </td>
  </tr>
</table>

Чтобы передать результат одного инструмента следующему, соберите [пайплайн](../pipelines.md). Запустите его и
один раз разрешите смену движков — дальше станция выполнит все шаги сама. В этом прогоне из одной строки получились ассеты для игры:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../media/game-assets-dark.svg">
    <img src="../media/game-assets-light.svg" width="880" alt="Из одной строки за 13,5 минуты получились четыре предмета для игры: 22 шага, шесть запусков движков и ни одного действия вручную после старта. У каждого предмета есть картинка, 3D-модель и карточка. Вместо кузнечных мехов нарисован колокол.">
  </picture>
</p>

[Как это устроено, что пошло не так и как собрать такой же](../game-assets.md) (на английском). Официального инструмента для 3D
в Verso пока нет: здесь модели делает [мой собственный](../tools.md).

<p align="center">
  <img src="../media/notch.gif" width="640" alt="Состояние и нагрузка станции в вырезе экрана MacBook">
  <br><sub>С помощью <a href="https://github.com/Ebullioscopic/Atoll">Atoll</a> Deck показывает нагрузку
  станции в вырезе экрана MacBook.</sub>
</p>

## Установка

### Verso Station

Откройте терминал на Ubuntu 24.04 или новее (x86-64 или [ARM64](#железо)).
Понадобятся ядро Linux 6.2 или новее и права `sudo`.
Скрипт подключит подписанный репозиторий apt и установит Verso Station вместе с Verso CLI.
Запустите службу и проверьте, что `verso status` выводит версию и состояние службы.

```sh
curl -fsSL https://gess32.github.io/verso/install.sh | sh   # подключает подписанный репозиторий apt и ставит verso-station
systemctl --user enable --now verso-station
verso status
```

Чтобы поставить и [окно станции](../window.md), выполните `sudo apt install verso-desktop`. Ему нужна Ubuntu 26.04 или новее:
в прежних выпусках нет той версии системной библиотеки libadwaita, на которой оно построено. Станции и `verso` она не нужна.

<details>
<summary>Без скрипта</summary>

```sh
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://gess32.github.io/verso/apt/verso.gpg | sudo tee /etc/apt/keyrings/verso.gpg >/dev/null
printf 'Types: deb\nURIs: https://gess32.github.io/verso/apt\nSuites: stable\nComponents: main\nSigned-By: /etc/apt/keyrings/verso.gpg\n' \
  | sudo tee /etc/apt/sources.list.d/verso.sources >/dev/null
sudo apt update && sudo apt install verso-station ffmpeg
```

Можно скачать `.deb` со страницы [выпуска](https://github.com/GESS32/verso/releases/latest) и выполнить
`sudo apt install ./verso-station_*.deb` в папке загрузки. Отдельный пакет не подключает репозиторий.
[Обновления](ru/quickstart.md#обновление) через `sudo apt upgrade` приходят только с подключённым репозиторием.

После установки любым из этих способов выполните команды `systemctl` и `verso status` из блока выше.

</details>

### Первая задача

Извлеките звук из двухсекундного ролика. Видеокарта и модель не понадобятся. Выполните команды в пустой папке.

```sh
sudo apt install ffmpeg
verso tools install /usr/share/verso/tools/extract-audio
verso tools activate verso/extract-audio
ffmpeg -v error -f lavfi -i testsrc=d=2 -f lavfi -i sine=d=2 -shortest clip.mp4
verso run verso/extract-audio video=clip.mp4 -o out
```

Последняя команда выведет путь к файлу WAV в папке `out/`.
Чтобы забрать результат позже, найдите задачу командой `verso runs list` и выполните `verso runs download RUN_ID`.

Когда вы [подключите модель](ru/quickstart.md#первый-ответ-модели), спросите её прямо в терминале: `verso chat "Ваш вопрос"`.

[Удаление](ru/quickstart.md#удаление)

<details>
<summary><b>Установить с помощью Claude Code или Codex</b></summary>

```text
Помоги установить Verso Station на этот компьютер по инструкции
https://github.com/GESS32/verso/blob/main/docs/quickstart.md.
Сначала проверь систему, архитектуру, требования и нет ли уже установленной версии.
Объясни план по-русски. Возьми выпуск, который поддерживает мою платформу,
проверь контрольную сумму, если она есть, и действуй по инструкции.
Сохрани мои настройки и данные. Спрашивай перед командами с правами
администратора, заменой файлов, остановкой служб, открытием доступа из сети
и загрузкой больших моделей.
Никогда не проси вставлять секреты в чат и не отключай защиту.
Если платформа не поддерживается, расскажи о вариантах и остановись.
Выполни пример из инструкции на тестовых данных и убедись, что из видео получился файл WAV.
Если шаг не удался, найди причину и объясни, что мешает.
В конце покажи, что изменилось, как повторить пример и как всё отменить.
```

</details>

### С другого устройства (по желанию)

По умолчанию Verso Station доступна только на этом компьютере. [Откройте доступ из домашней сети](ru/quickstart.md#домашняя-сеть)
и выполните `verso devices pair laptop` на станции. Выберите один из двух клиентов.

Вне дома к станции можно [подключаться через Tailscale](ru/quickstart.md#вне-дома). Включите этот доступ на станции
и войдите в Tailscale на обоих устройствах.

**Verso Deck для Мака** рассчитан на macOS 13 и новее. Я проверил его только на Apple silicon.

```sh
brew install gess32/tap/verso-deck && verso-deck
```

После `brew upgrade` закройте Deck и откройте заново. Если нет Homebrew,
[скачайте DMG](https://github.com/GESS32/verso/releases?q=deck-v&expanded=true). У приложения пока нет подписи Apple.
При первом запуске откройте **Системные настройки → Конфиденциальность и безопасность → Все равно открыть**.

Станция напечатает одноразовый код и ссылку, которая начинается с `verso://pair?`.
В Deck выберите **Станция → Подключить станцию…** и вставьте всю ссылку, а не только код.

**Verso CLI.** На Маке выполните `brew install gess32/tap/verso`.
Для других систем см. [установку CLI](../cli.md#install). Выполните обе команды, которые вывела станция при подключении.

## Железо

| Verso Station | Что проверено |
| --- | --- |
| Ubuntu 26.04, x86-64 | Очередь, движки и песочница с AMD Radeon RX 9070 XT |
| Ubuntu 24.04 и 26.04, ARM64 | Только установка и первая задача в контейнерах без видеокарты |

[Отчёты о железе](../hardware-reports.md) ·
[Прислать отчёт](https://github.com/GESS32/verso/issues/new?template=install-report.yml) можно и по-русски.

## Движки, инструменты и агенты

**Движки.** Для чата подойдёт Strata или сервер с API, совместимым с OpenAI, для картинок — ComfyUI.
Чтобы Verso мог запускать и останавливать движки на одной видеокарте, [настройте драйвер](../engines.md).
Если движок чата остановился ради другой задачи, он [не всегда запускается снова сам](../engines.md#the-queue).

**[Официальные инструменты](../../apps/station/tools/README.md)** помогут расшифровать запись, увеличить картинку
или найти информацию в интернете. На новой станции инструментов нет, вы ставите
нужные сами. Некоторым требуется модель или программа, например FFmpeg. [Как написать свой инструмент](../tools.md).

**[ИИ-агентам](../coding-agents.md)** можно дать доступ к инструментам станции через MCP, сохранив привычную модель.
Если хотите использовать модель станции, запустите агента на самой станции или подключитесь с Мака через Verso Deck.
Движок должен понимать формат API агента. Например, для Claude Code нужен формат Anthropic.

## Помощь

[Все руководства](../README.md) · [Если что-то не работает](../troubleshooting.md) ·
[Сообщить об ошибке](https://github.com/GESS32/verso/issues/new?template=bug.yml) · [Планы](ru/roadmap.md) ·
[Как это устроено](../architecture.md) · [Как помочь проекту](../../CONTRIBUTING.md)

## Поддержать Verso

Verso — бесплатный проект с открытым кодом. Для двух шагов из [планов](ru/roadmap.md) понадобится новое железо.

1. **Вторая станция.** Нужна для разработки [Verso Orbit](ru/roadmap.md#verso-orbit-несколько-станций-как-одна).
   Он объединит несколько компьютеров общей очередью и будет
   распределять задачи между ними, чтобы вся работа заканчивалась как можно быстрее. Для каждой задачи он поищет
   свободную видеокарту, где уже работает нужный движок.
2. **Устройство KVM, например [PiKVM](https://pikvm.org).** Хочу, чтобы из Verso можно было
   [включить станцию издалека и управлять ею](ru/roadmap.md#удалённое-включение-и-управление-станцией): видеть экран и пользоваться клавиатурой и мышью прямо
   в приложениях Verso.

Помочь с покупкой железа можно на [Buy Me a Coffee](https://buymeacoffee.com/gess32).
Ещё можно [сообщить об ошибке](https://github.com/GESS32/verso/issues/new?template=bug.yml)
или [рассказать, как Verso работает на вашем железе](../hardware-reports.md#send-a-report).
Если установить Verso не получилось, мне тоже важно об этом узнать. Спасибо за любую помощь.

<a href="https://buymeacoffee.com/gess32"><img src="https://img.shields.io/badge/Buy_me_a_coffee-FFDD00?style=for-the-badge&logo=buymeacoffee&logoColor=000" alt="Поддержать Verso на Buy Me a Coffee" height="40"></a>

## Лицензия

[MPL-2.0](../../LICENSE). Об имени и логотипе Verso — [TRADEMARKS.md](../../TRADEMARKS.md).

## Благодарности

Спасибо авторам этих проектов.

[Strata](https://github.com/Niko1221/Strata) ·
[ComfyUI](https://github.com/Comfy-Org/ComfyUI) · [FFmpeg](https://ffmpeg.org) ·
[Atoll](https://github.com/Ebullioscopic/Atoll) · [bubblewrap](https://github.com/containers/bubblewrap).
