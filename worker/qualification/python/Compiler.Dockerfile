# Non-production compatibility proposal only. No default base or unlocked install.
# Administrator supplies an approved official python image@sha256:<digest>.
ARG BASE_IMAGE
FROM ${BASE_IMAGE}
COPY requirements.lock /opt/compiler/requirements.lock
RUN python -m pip install --no-cache-dir --only-binary=:all: --require-hashes -r /opt/compiler/requirements.lock \
    && python -c "import importlib.metadata; assert importlib.metadata.version('componentize-py') == '0.25.1'" \
    && componentize-py --version
USER 65532:65532
WORKDIR /work
ENTRYPOINT ["componentize-py"]
