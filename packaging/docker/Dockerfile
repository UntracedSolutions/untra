# syntax=docker/dockerfile:1
# Образ из готового release-бинарника: V8 и весь инструментарий сборки (ADR 012) остаются снаружи.
# Контекст — каталог с `untra` (linux-x64, release) и `chromium-data/` из архива и `profiles/` (packaging/sync_profiles.sh <каталог>):
#   tar -xzf untra-v<версия>-x86_64-unknown-linux-gnu.tar.gz -C ctx/
#   docker build -f packaging/docker/Dockerfile -t untra ctx/
# Базовый образ должен иметь glibc не старше, чем у машины сборки бинарника
# (бинарник, собранный на glibc 2.43, на debian:bookworm не запустится).
ARG BASE_IMAGE=ubuntu:26.04
FROM ${BASE_IMAGE}
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates libstdc++6 libfreetype6 libfontconfig1 \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 10001 untra \
 && useradd --system --uid 10001 --gid untra --create-home --home-dir /home/untra untra
COPY --chmod=0755 untra /usr/local/bin/untra
COPY chromium-data/ /usr/local/share/untra/chromium-data/
COPY profiles/ /usr/share/untra/profiles/
USER untra:untra
WORKDIR /home/untra
ENV UNTRA_HOME=/home/untra
# Профиль обязателен (умолчаний нет), выбор явный: эталонный из образа (UNTRA_PROFILE=/usr/share/untra/profiles/<имя>-ref.json),
# свой — смонтировать файл; либо передать --profile.
#   docker run --rm -p 9222:9222 -v ./profile.json:/profile.json:ro -e UNTRA_PROFILE=/profile.json untra cdp --bind 0.0.0.0
EXPOSE 9222
# Без curl: bash /dev/tcp, ответ /json/version должен быть HTTP 200.
# Порт берётся из UNTRA_CDP_PORT (по умолчанию 9222); при другом --port задать ту же переменную.
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/${UNTRA_CDP_PORT:-9222} && printf 'GET /json/version HTTP/1.0\\r\\nHost: localhost\\r\\n\\r\\n' >&3 && head -n1 <&3 | grep -q ' 200 '"]
ENTRYPOINT ["untra"]
CMD ["cdp", "--bind", "0.0.0.0"]
