FROM python:3.12-slim
RUN apt-get update && apt-get install -y --no-install-recommends nodejs npm ca-certificates && npm install -g agent-browser && agent-browser install --with-deps && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY scripts/ scripts/
COPY public/study-sites.json public/study-sites.json
COPY server/catalog.py server/catalog.py
COPY server/industries.py server/industries.py
COPY src/logic.ts src/logic.ts
ENV PYTHONUNBUFFERED=1
EXPOSE 8080
CMD ["python", "server/catalog.py"]
