# syntax=docker/dockerfile:1
FROM node:24.14.1-bookworm-slim@sha256:b506e7321f176aae77317f99d67a24b272c1f09f1d10f1761f2773447d8da26c AS build
WORKDIR /build
RUN npm install --global npm@11.11.0
COPY package.json package-lock.json tsconfig.json ./
COPY apps/web apps/web
# The Worker is a workspace of the lockfile; the image serves only the built page.
COPY apps/worker/package.json apps/worker/package.json
COPY packages/api packages/api
RUN npm ci
# These are public browser configuration, never credentials. They are compiled into JS.
ARG VITE_SPIRAL_CLIENT_ID
ARG VITE_SPIRAL_AUTH_URL=https://auth.spiraldb.com
ARG VITE_O11Y_ORIGIN
# Empty selects https://api.spiraldb.dev/apps/<VITE_SPIRAL_CLIENT_ID>.
ARG VITE_O11Y_APP_AUDIENCE
RUN npx tsc --noEmit && npm run build

FROM nginxinc/nginx-unprivileged:stable-alpine@sha256:f5116ed4606f3eb015dd4a8e28cb9b351476dc0ad4bc6e9f93b19cec130cdf03 AS runtime
COPY deploy/container/default.conf.template /etc/nginx/templates/default.conf.template
COPY --from=build /build/apps/web/dist /usr/share/nginx/html
ENV O11Y_BACKEND_ORIGIN=http://backend:8080
USER 101:101
EXPOSE 8080
# nginx handles SIGQUIT by draining active connections.
STOPSIGNAL SIGQUIT
