# regulus-server, built from the regulus source that docker-compose.yaml pins
# (the `regulus-src` build context).

FROM eclipse-temurin:21-jdk AS build
WORKDIR /src
COPY --from=regulus-src . .
RUN ./gradlew --no-daemon :platform:server:regulus-server:shadowJar \
    && cp platform/server/regulus-server/build/libs/regulus-server-*.jar /regulus-server.jar

FROM eclipse-temurin:21-jre
RUN useradd --system --uid 10001 --no-create-home regulus \
    && mkdir /data && chown regulus /data
COPY --from=build /regulus-server.jar /app/regulus-server.jar
USER regulus
WORKDIR /data
EXPOSE 8787
ENTRYPOINT ["java", "-jar", "/app/regulus-server.jar", "serve", "--host", "0.0.0.0", "--port", "8787"]
CMD ["--profiles", "eu-ai-act,uk-gdpr,fca-sysc", \
     "--deployment-region", "europe-west2", \
     "--audit-file", "/data/audit.jsonl", \
     "--kill-switch-store", "/data/kill-switch.json"]
