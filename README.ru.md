# Flacron

> Время циклично. Но задачи не обязаны ходить по кругу.

[English](README.md) · [Русский](README.ru.md)

[![CI](https://github.com/SashaAkana/flacron/actions/workflows/ci.yml/badge.svg)](https://github.com/SashaAkana/flacron/actions/workflows/ci.yml) [![Audit](https://github.com/SashaAkana/flacron/actions/workflows/security.yml/badge.svg)](https://github.com/SashaAkana/flacron/actions/workflows/security.yml) [![Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

Небольшой планировщик задач для Linux на Rust. Читаемый YAML, предсказуемые расписания в UTC, группы процессов и журнал выполнения JSONL. Для задач, которым уже тесно в crontab, но не нужна полноценная платформа оркестрации.

```yaml
jobs:
  - name: heartbeat
    command: 'echo meow'
    every: 5s
    prevent_overlap: true
    timeout: 2s
```

Фрагмент задачи; полный рабочий пример — [config.yml](config.yml). Без базы данных, веб-интерфейса и кластера.

## Возможности

- Интервалы в Ruby-стиле, ежедневные запуски, Unix cron и несколько расписаний на задачу.
- Фильтры по дням недели и временным окнам, включая переход через полночь.
- Атомарная защита от пересечений, ограничение параллелизма и повторы только после ошибок.
- Журнал попыток с UUID, логи команд и обнаружение незавершённых попыток при перезапуске.
- Завершение групп процессов, проверяемое снижение привилегий и блокировка второго экземпляра.
- Диагностические команды `validate`, `next`, `status` и `history` без запуска задач.

## Попробовать без воздействия на production

Linux или WSL2, Rust 1.85+ и Cargo:

```bash
cargo build --release
./target/release/flacron validate config.yml
./target/release/flacron next config.yml
./target/release/flacron run config.yml
```

Демонстрационная конфигурация записывает безвредные сообщения в локальные каталоги. Остановка — Ctrl+C. `next` показывает ближайшие исходные срабатывания и результат фильтра, а не гарантированный запуск.

В релизной версии с `Cargo.lock` используйте `cargo build --release --locked`.

## Документация

- [Конфигурация](docs/ru/configuration.md) — все поля и точная семантика расписаний.
- [Архитектура](docs/ru/architecture.md) — диспетчеризация, состояние, отказы и ограничения.
- [Сборка и установка](docs/ru/operations.md) — systemd, логи, безопасность и обновления.
- [Тесты и релизы](docs/ru/testing.md) — Rust, Python, Actions и подготовка релиза.
- [История изменений](CHANGELOG.md) · [Безопасность](SECURITY.md)

Flacron — личный проект Flamy Studio, а не полная замена cron или systemd timers. Только Linux, расписания UTC, зависимости проверяют готовность, пропущенные запуски не воспроизводятся. Перед использованием ознакомьтесь с архитектурными ограничениями.

## Лицензия

[Apache License 2.0](LICENSE). Исходное уведомление MIT сохранено в [LICENSE-MIT-original](LICENSE-MIT-original).

---

У твоего сервера есть планы. Теперь они в YAML.
