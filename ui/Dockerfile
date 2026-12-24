# Build from the repository root: docker build -f ui/Dockerfile .
FROM node:24-slim
WORKDIR /app
COPY ui/package.json ui/package-lock.json ./
RUN npm ci
COPY ui .
# `next build` bakes the tracker address into the /api proxy.
ARG TRACKER_URL
RUN npm run build
CMD ["sh", "-c", "exec npx next start -H 0.0.0.0 -p ${PORT:-3100}"]
