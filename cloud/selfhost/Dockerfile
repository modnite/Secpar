# Secpar's account service and relay in one container, for people who run their own server.
# Build from the repository's cloud/ folder: docker build -f selfhost/Dockerfile -t secpar-server .
FROM node:24-bookworm-slim
WORKDIR /srv
COPY accounts/package.json accounts/package-lock.json accounts/
COPY rendezvous/package.json rendezvous/package-lock.json rendezvous/
RUN cd accounts && npm ci --no-audit --no-fund && cd ../rendezvous && npm ci --no-audit --no-fund && npm cache clean --force
COPY accounts accounts
COPY rendezvous rendezvous
COPY selfhost/start.mjs selfhost/start.mjs
ENV SECPAR_DATA=/data WRANGLER_SEND_METRICS=false
VOLUME /data
EXPOSE 8787
CMD ["node", "selfhost/start.mjs"]
