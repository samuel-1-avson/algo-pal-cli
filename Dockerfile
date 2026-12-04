FROM python:3.12-slim

WORKDIR /app

COPY pyproject.toml README.md ./
COPY quant_os ./quant_os

RUN pip install --no-cache-dir -e .

ENV QUANT_OS_LIVE_EXECUTION_ENABLED=false
EXPOSE 8000

CMD ["uvicorn", "quant_os.api.server:app", "--host", "0.0.0.0", "--port", "8000"]
