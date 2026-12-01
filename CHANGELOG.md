# Changelog / История изменений

## 0.1.1

- Corrected copyright, authorship and release packaging. Apache-2.0 only. / Исправлено авторство, лицензирование и состав релизных архивов.

## 0.1.0

### Changed / Изменено

- Reset prototype version 1.0.0 to pre-1.0 public candidate; Linux-only support, declared MSRV 1.85. / Сброс версии прототипа до публичного кандидата; только Linux, заявленный MSRV 1.85.
- Strict YAML validation, corrected AM/PM and zero/overflow duration checks, Unix cron normalization, epoch-anchored intervals, overnight filters and missed-trigger policy. / Строгий YAML, исправление времени и длительностей, нормализация cron, интервалы с якорем, ночные окна и политика пропусков.
- Atomic invocation reservations, global concurrency cap, actual dependency gates, retry only on failure. / Атомарное резервирование, лимит параллелизма, реальные зависимости, повтор только при ошибке.
- Checked credentials, supplementary group clearing, process-group timeout/shutdown and tracked async tasks. / Проверка смены прав, очистка групп, завершение групп процессов и отслеживание задач.
- Persistent flock, attempt-level UUID journal, orphan detection across rotations, torn-tail handling. / Постоянный flock, UUID-журнал попыток, обнаружение незавершённых запусков и обработка оборванной строки.
- Diagnostic CLI, safe demo and systemd unit; bilingual documentation, tests, CI, audit and native Linux release workflows. / Диагностический CLI, безопасный пример, systemd, двуязычные документы, тесты, CI, аудит и релизы.
- Apache-2.0 with original MIT notice retained. / Apache-2.0 с сохранением исходного уведомления MIT.

Validation: CI and release pipeline passed on Linux x86_64 and ARM64.
