# Тесты, GitHub Actions и релизы

[English](../en/testing.md) · [Главная](../../README.ru.md)

## Первичная подготовка исходников

Архив подготовлен без доступного Rust toolchain и crates.io. Поэтому `Cargo.lock` и результат rustfmt требуется получить на Linux/WSL или в GitHub Actions перед релизом. Архив не содержит заявления об успешной компиляции или прохождении тестов.

Локальная подготовка:

```bash
cargo generate-lockfile
cargo fmt --all
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --locked --release
python3 tests/smoke.py --bin target/release/flacron
sudo python3 tests/smoke.py --bin target/release/flacron Smoke.test_run_as_drops_uid_gid_and_supplementary_groups
```

Python использует только стандартную библиотеку. Тесты создают временную конфигурацию, журналы и каталоги, исполняют безопасные shell-команды. Root-тест запускайте только на доверенной изолированной машине. Непривилегированный набор пропускает root-тест, и наоборот. Реального обслуживания, перезагрузок или бэкапов нет. Rust unit-тесты покрывают длительности и время, конфигурацию/граф, интервалы с якорем и без него, окна через полночь, Unix cron, исчерпанные расписания, резервирования, зависимости, ротацию/восстановление и PID-блокировку. Интеграционные тесты проверяют реальные процессы, повторы, пересечения, завершение группы, параллелизм и смену привилегий.

## GitHub Actions

- `CI`: Ubuntu x86_64 stable + Rust 1.85, ARM64 stable; lockfile, fmt, Clippy, unit-тесты, release-сборка, проверка конфигов, интеграционные тесты и systemd. Первый запуск без Cargo.lock формирует временный lockfile и форматирует исходники в CI; x86 stable выгружает `bootstrap-source` с `Cargo.lock` и `src/`. Это исключение при первичной подготовке, не штатный format gate.
- `Bootstrap source`: ручная генерация `Cargo.lock` и форматирование `src/`, артефакт без доступа на запись в репозиторий; удобно на Windows без WSL.
- `Dependency audit`: RustSec раз в неделю и при изменениях зависимостей. `serde_yaml` оставлен из прототипа; upstream не поддерживается. Оцените предупреждение и запланируйте миграцию парсера вместо скрытого подавления.
- `Release`: по тегу версии, требует закоммиченный lockfile и чистый rustfmt, повторяет lint/тесты на обеих архитектурах, собирает архивы и сверяет SHA-256 перед публикацией. Бинарники под Ubuntu 24.04 glibc. Если хотя бы одна сборка не проходит, релиз не публикуется.
- Dependabot еженедельно проверяет Cargo и GitHub Actions.

### Windows PowerShell, GitHub CLI

После создания/публикации репозитория `SashaAkana/flacron` воспользуйтесь вкладкой Actions или GH CLI. Из корня репозитория:

```powershell
gh auth status
gh workflow run bootstrap.yml --ref main
gh run list --workflow bootstrap.yml --limit 5
# Вместо RUN_ID укажите ID завершившегося bootstrap-запуска.
gh run download RUN_ID -n bootstrap-source -D .bootstrap
Copy-Item .bootstrap\Cargo.lock .\Cargo.lock
Copy-Item .bootstrap\src\* .\src\ -Recurse -Force
Remove-Item .bootstrap -Recurse -Force
git add Cargo.lock src
git commit -m "chore: lock dependencies and format source"
git push
gh run list --workflow ci.yml --limit 5
```

Проверьте diff перед коммитом. Ошибки компиляции/lint/тестов в CI исправьте до тега. Не создавайте релиз вручную через `gh release create`: публикацией управляет workflow.

```powershell
git tag -a v0.1.0 -m "Flacron 0.1.0"
git push origin v0.1.0
```

Создавайте тег только после успешного CI с закоммиченным lockfile, проверки аудита и smoke-теста на Linux. Если имя/владелец репозитория отличаются, исправьте ссылки бейджей. Доступность hosted ARM64 зависит от условий аккаунта/репозитория GitHub; если runner недоступен, используйте подходящий ARM runner вместо выпуска непроверенной сборки. Сторонние Actions указаны по тегам/веткам; для более строгого контроля цепочки поставки закрепите проверенные полные commit SHA.
