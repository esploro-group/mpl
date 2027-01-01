# The regulog CLI, for `regulog verify-record`, installed from the regulog source
# that docker-compose.yaml pins (the `regulog-src` build context).

FROM python:3.12-slim
COPY --from=regulog-src . /src
RUN pip install --no-cache-dir /src/packages/regulog-core /src/packages/regulog-cli
USER 1000:1000
ENTRYPOINT ["regulog"]
