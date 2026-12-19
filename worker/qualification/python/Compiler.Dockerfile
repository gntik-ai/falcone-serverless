# Non-production alpha compiler. BASE_IMAGE is validated against base.json by CI.
ARG BASE_IMAGE
FROM ${BASE_IMAGE}
LABEL org.opencontainers.image.source="https://github.com/gntik-ai/falcone-serverless"
ENV PYTHONDONTWRITEBYTECODE=1 PIP_DISABLE_PIP_VERSION_CHECK=1
COPY requirements.lock /opt/compiler/requirements.lock
RUN python -m pip install --no-compile --no-cache-dir --only-binary=:all: --require-hashes -r /opt/compiler/requirements.lock \
    && python -c "import importlib.metadata; assert importlib.metadata.version('componentize-py') == '0.25.1'" \
    && componentize-py --version
USER 65532:65532
WORKDIR /work
ENTRYPOINT ["componentize-py"]
