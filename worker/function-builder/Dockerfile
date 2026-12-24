# Beta only. Preserve the approved compiler layers without reinstalling Python.
FROM ghcr.io/gntik-ai/falcone-python-alpha-compiler@sha256:d8c54a30e451fe5b96d44755b8fe8d05175ac91d8fa3a635763512ee398e31f4
LABEL org.opencontainers.image.title="falcone-function-builder (non-production beta)"
USER 0:0
# Python's standard-library downloader avoids adding packages to the base.
COPY worker/function-builder/install_tools.py /opt/function-builder/install_tools.py
RUN python /opt/function-builder/install_tools.py
COPY worker/function-builder/builder.py worker/function-builder/wrapper.py.in /opt/function-builder/
COPY worker/qualification/python/component_metadata.py worker/qualification/python/sample.wac worker/qualification/python/requirements.lock /opt/function-builder/
COPY worker/wit/host.wit /opt/function-builder/host.wit
COPY docs/contracts/language-profile-matrix.json /opt/function-builder/matrix.json
RUN python -c 'import json,pathlib; p=pathlib.Path("/opt/function-builder"); profile=json.loads(p.joinpath("matrix.json").read_text())["profiles"]["python"]; allowance=profile["evidence"]["januaryAlphaAllowance"]; assert allowance["compiler"]["image"] == "ghcr.io/gntik-ai/falcone-python-alpha-compiler@sha256:d8c54a30e451fe5b96d44755b8fe8d05175ac91d8fa3a635763512ee398e31f4"; assert allowance["sourceBuilds"] is False and allowance["securityQualified"] is False; p.joinpath("owner.json").write_text(json.dumps(profile)); p.joinpath("matrix.json").unlink()'
ENV PYTHONDONTWRITEBYTECODE=1
USER 65532:65532
WORKDIR /work
ENTRYPOINT ["python", "-I", "-B", "/opt/function-builder/builder.py"]
