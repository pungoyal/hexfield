FROM python:3.15-slim@sha256:614f36057c9e5cc2d5e0f537d9e6986170e27bc010d05aefe969ab3e11da9f5f AS build
WORKDIR /src
COPY pyproject.toml README.md LICENSE ./
COPY hexfield ./hexfield
RUN pip install --no-cache-dir --root-user-action=ignore --prefix=/install .

FROM python:3.15-slim@sha256:614f36057c9e5cc2d5e0f537d9e6986170e27bc010d05aefe969ab3e11da9f5f
LABEL org.opencontainers.image.source=https://github.com/pungoyal/hexfield \
      org.opencontainers.image.description="Hexfield: a hex-board settling and trading game" \
      org.opencontainers.image.licenses=MIT
RUN useradd --create-home --uid 10001 hexfield && install -d -o hexfield -m 700 /data /backups
COPY --from=build /install /usr/local
USER hexfield
WORKDIR /data
ENV HEXFIELD_HOME=/data PYTHONUNBUFFERED=1
VOLUME /data
EXPOSE 8765
ENTRYPOINT ["hexfield-web", "--lan", "--no-browser"]
ARG HEXFIELD_BUILD
ENV HEXFIELD_BUILD=$HEXFIELD_BUILD
