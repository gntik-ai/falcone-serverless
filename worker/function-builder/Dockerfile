# Beta only. Preserve the approved compiler layers without reinstalling Python.
# Stage 1 builds the pinned wasi-virt revision from versions.toml with --locked. Only this image
# build uses the network; a build of user source never does.
FROM docker.io/library/rust:1.99.1-slim-trixie@sha256:b8e062b1c3a80183df83d9ba187cadd2b5ab84bc78d453dbfeb2fccd5f982247 AS wasi-virt
COPY worker/qualification/javascript/versions.toml /versions.toml
# Kept for the final stage before apt-get runs, so it is the pinned image's own file; its SHA-256
# is checked against versions.toml by install_js_tools.py.
RUN cp /usr/lib/x86_64-linux-gnu/libatomic.so.1.2.0 /libatomic.so.1
# wasi-virt's wasm-opt dependency compiles C++. The binary is linked statically so that it runs
# on the compiler base's older glibc without extra packages.
RUN apt-get update && apt-get install -y --no-install-recommends curl g++ \
    && rm -rf /var/lib/apt/lists/*
# The source archive of the fixed revision is checked against versions.toml before it is unpacked.
# --path is built from outside /src, so the archive's rust-toolchain.toml does not select a toolchain.
RUN field() { sed -n "/^\[wasi_virt\]/,/^\[/s|^$1 = \"\(.*\)\"$|\1|p" /versions.toml; } \
    && url=$(field source) && sha=$(field sha256) && test -n "$url" && test -n "$sha" \
    && curl -fsSL --retry 3 -o /tmp/wasi-virt.tar.gz "$url" \
    && echo "$sha  /tmp/wasi-virt.tar.gz" | sha256sum -c - \
    && mkdir /src && tar -xzf /tmp/wasi-virt.tar.gz -C /src --strip-components=1 \
    && RUSTFLAGS='-C target-feature=+crt-static -C link-arg=-static-libstdc++ -C link-arg=-static-libgcc' \
       cargo install --locked --target x86_64-unknown-linux-gnu --path /src --root /out

# The source checker reuses compat_go verbatim and has no crate dependencies.
COPY worker/function-builder/check_go.rs /checker/function-builder/check_go.rs
COPY worker/src/adapters/compat_go.rs /checker/src/adapters/compat_go.rs
RUN rustc --edition=2024 -D warnings -O -C target-feature=+crt-static /checker/function-builder/check_go.rs -o /check-go

FROM ghcr.io/gntik-ai/falcone-python-alpha-compiler@sha256:d8c54a30e451fe5b96d44755b8fe8d05175ac91d8fa3a635763512ee398e31f4
LABEL org.opencontainers.image.title="falcone-function-builder (non-production beta)"
USER 0:0
# Python's standard-library downloader avoids adding packages to the base.
COPY worker/function-builder/install_tools.py /opt/function-builder/install_tools.py
RUN python /opt/function-builder/install_tools.py
# JavaScript and TypeScript tools: every archive is checked against versions.toml's SHA-256 here.
COPY worker/qualification/javascript/versions.toml /opt/function-builder/javascript-versions.toml
COPY worker/function-builder/install_js_tools.py /tmp/js-install/install_js_tools.py
COPY worker/function-builder/js-tools /tmp/js-install/js-tools
# Node.js cannot start without it; LD_LIBRARY_PATH names this directory for Node.js only.
COPY --from=wasi-virt /libatomic.so.1 /opt/function-builder/js/lib/libatomic.so.1
RUN python /tmp/js-install/install_js_tools.py /opt/function-builder/javascript-versions.toml /opt/function-builder/js \
    && rm -rf /tmp/js-install /root/.npm
COPY --from=wasi-virt /out/bin/wasi-virt /opt/function-builder/js/wasi-virt
# Go pins are exactly the qualification pins, verified before extraction.
COPY worker/src/qualification/go_versions.toml /opt/function-builder/go-versions.toml
COPY worker/function-builder/install_go_tools.py worker/function-builder/go-proxy.toml /opt/function-builder/
COPY worker/function-builder/install_js_tools.py /opt/function-builder/install_js_tools.py
RUN python /opt/function-builder/install_go_tools.py /opt/function-builder/go-versions.toml /opt/function-builder/go
COPY --from=wasi-virt /check-go /opt/function-builder/go/check-go
# Preview .NET tools: SDK, NativeAOT packages and WASI SDK are verified during image build.
COPY worker/function-builder/dotnet_versions.toml worker/function-builder/install_dotnet_tools.py worker/function-builder/FalconeDotnetCheck.cs /opt/function-builder/
COPY worker/qualification/profiles/dotnet/Example.csproj /opt/function-builder/dotnet-profile.csproj
RUN python /opt/function-builder/install_dotnet_tools.py /opt/function-builder/dotnet_versions.toml /opt/function-builder/dotnet /opt/function-builder/FalconeDotnetCheck.cs /opt/function-builder/dotnet-profile.csproj
COPY worker/function-builder/dotnet_builder.py worker/function-builder/wrapper.cs.in worker/function-builder/helper.cs.in /opt/function-builder/
COPY worker/function-builder/system-stubs /opt/function-builder/system-stubs
RUN mkdir /opt/function-builder/go/system-stubs \
    && for stub in /opt/function-builder/system-stubs/*.wat; do \
         /opt/function-builder/go/wasm_tools/wasm-tools parse "$stub" -o "/opt/function-builder/go/system-stubs/$(basename "$stub" .wat).wasm" || exit 1; \
       done
COPY worker/function-builder/go_builder.py worker/function-builder/wrapper.go.in worker/function-builder/helper.go.in /opt/function-builder/
# Java: a digest-pinned JDK and TeaVM; TeaVM's module then takes the JavaScript profile's steps.
COPY worker/function-builder/java_versions.toml /opt/function-builder/java_versions.toml
COPY worker/function-builder/install_java_tools.py worker/function-builder/FalconeJavaTool.java worker/function-builder/FalconeBridge.java worker/function-builder/Falcone.java worker/function-builder/java_builder.py /opt/function-builder/
RUN python /opt/function-builder/install_java_tools.py /opt/function-builder/java_versions.toml /opt/function-builder/java /opt/function-builder/FalconeJavaTool.java
COPY worker/src/adapters/javascript/wrapper.mjs /opt/function-builder/wrapper.mjs
COPY worker/function-builder/builder.py worker/function-builder/js_builder.py worker/function-builder/check_source.mjs worker/function-builder/wrapper.py.in /opt/function-builder/
COPY worker/qualification/python/component_metadata.py worker/qualification/python/sample.wac worker/qualification/python/requirements.lock /opt/function-builder/
COPY worker/wit/host.wit worker/wit/secrets.wit worker/wit/clock.wit /opt/function-builder/
COPY docs/contracts/language-profile-matrix.json /opt/function-builder/matrix.json
# The owner record's toolchain identity must describe exactly this image's pins, base and recipe.
COPY worker/function-builder/Dockerfile worker/function-builder/install_tools.py worker/function-builder/install_js_tools.py worker/function-builder/toolchain.py worker/function-builder/js_builder.py worker/function-builder/check_source.mjs /tmp/recipe/worker/function-builder/
COPY worker/function-builder/js-tools/package.json worker/function-builder/js-tools/package-lock.json /tmp/recipe/worker/function-builder/js-tools/
COPY worker/src/adapters/javascript/wrapper.mjs /tmp/recipe/worker/src/adapters/javascript/
COPY worker/wit/host.wit worker/wit/secrets.wit worker/wit/clock.wit /tmp/recipe/worker/wit/
RUN python -I -B /tmp/recipe/worker/function-builder/toolchain.py /opt/function-builder/matrix.json /opt/function-builder/javascript-versions.toml /tmp/recipe \
    && rm -rf /tmp/recipe
# Go's recipe includes its source checker, wrapper, stubs and metadata gate.
COPY worker/function-builder/builder.py worker/function-builder/check_go.rs worker/function-builder/go_builder.py worker/function-builder/install_go_tools.py worker/function-builder/wrapper.go.in worker/function-builder/helper.go.in /tmp/go-recipe/worker/function-builder/
COPY worker/function-builder/Dockerfile worker/function-builder/install_js_tools.py worker/function-builder/go-proxy.toml /tmp/go-recipe/worker/function-builder/
COPY worker/function-builder/system-stubs/environment.wat worker/function-builder/system-stubs/filesystem.wat worker/function-builder/system-stubs/monotonic-clock.wat worker/function-builder/system-stubs/preopens.wat worker/function-builder/system-stubs/stderr.wat worker/function-builder/system-stubs/stdin.wat worker/function-builder/system-stubs/stdout.wat worker/function-builder/system-stubs/streams.wat worker/function-builder/system-stubs/wall-clock.wat /tmp/go-recipe/worker/function-builder/system-stubs/
COPY worker/function-builder/js-tools/package.json worker/function-builder/js-tools/package-lock.json /tmp/go-recipe/worker/function-builder/js-tools/
COPY worker/qualification/javascript/versions.toml /tmp/go-recipe/worker/qualification/javascript/
COPY worker/src/adapters/compat_go.rs /tmp/go-recipe/worker/src/adapters/
COPY worker/wit/host.wit worker/wit/secrets.wit worker/wit/clock.wit /tmp/go-recipe/worker/wit/
COPY worker/qualification/python/component_metadata.py /tmp/go-recipe/worker/qualification/python/
RUN python -I -B /opt/function-builder/go_builder.py /opt/function-builder/matrix.json /opt/function-builder/go-versions.toml /tmp/go-recipe \
    && cp -a /tmp/go-recipe /tmp/dotnet-recipe \
    && rm -rf /tmp/go-recipe
# .NET shares Go's merger, stubs and metadata gate, with its preview compiler and handler.
COPY worker/function-builder/dotnet_builder.py worker/function-builder/dotnet_versions.toml worker/function-builder/install_dotnet_tools.py worker/function-builder/FalconeDotnetCheck.cs worker/function-builder/wrapper.cs.in worker/function-builder/helper.cs.in /tmp/dotnet-recipe/worker/function-builder/
COPY worker/qualification/profiles/dotnet/Example.csproj /tmp/dotnet-recipe/worker/qualification/profiles/dotnet/
COPY worker/function-builder/system-stubs/error.wat worker/function-builder/system-stubs/poll.wat worker/function-builder/system-stubs/exit.wat worker/function-builder/system-stubs/terminal-input.wat worker/function-builder/system-stubs/terminal-output.wat worker/function-builder/system-stubs/terminal-stdin.wat worker/function-builder/system-stubs/terminal-stdout.wat worker/function-builder/system-stubs/terminal-stderr.wat /tmp/dotnet-recipe/worker/function-builder/system-stubs/
RUN python -I -B -c 'import sys; sys.path.insert(0, "/opt/function-builder"); import dotnet_builder; dotnet_builder.main()' /opt/function-builder/matrix.json /opt/function-builder/dotnet_versions.toml /tmp/dotnet-recipe \
    && rm -rf /tmp/dotnet-recipe
# Java's recipe includes the JavaScript profile's steps it runs.
COPY worker/function-builder/Dockerfile worker/function-builder/builder.py worker/function-builder/java_builder.py worker/function-builder/FalconeBridge.java worker/function-builder/Falcone.java worker/function-builder/FalconeJavaTool.java worker/function-builder/install_java_tools.py worker/function-builder/install_js_tools.py worker/function-builder/install_tools.py worker/function-builder/java_versions.toml worker/function-builder/js_builder.py /tmp/java-recipe/worker/function-builder/
COPY worker/function-builder/js-tools/package.json worker/function-builder/js-tools/package-lock.json /tmp/java-recipe/worker/function-builder/js-tools/
COPY worker/qualification/javascript/versions.toml /tmp/java-recipe/worker/qualification/javascript/
COPY worker/qualification/python/component_metadata.py /tmp/java-recipe/worker/qualification/python/
COPY worker/src/adapters/javascript/wrapper.mjs /tmp/java-recipe/worker/src/adapters/javascript/
COPY worker/wit/host.wit worker/wit/secrets.wit worker/wit/clock.wit /tmp/java-recipe/worker/wit/
RUN python -I -B -c 'import sys; sys.path.insert(0, "/opt/function-builder"); import java_builder; java_builder.main()' /opt/function-builder/matrix.json /opt/function-builder/java_versions.toml /opt/function-builder/javascript-versions.toml /tmp/java-recipe \
    && rm -rf /tmp/java-recipe
RUN python -c 'import json,pathlib; p=pathlib.Path("/opt/function-builder"); profile=json.loads(p.joinpath("matrix.json").read_text())["profiles"]["javascript"]; allowance=profile["evidence"]["javascriptBuildAllowance"]; assert profile["status"] == "disabled" and allowance["sourceBuilds"] is False and allowance["securityQualified"] is False and allowance["scope"] == "non-production"; p.joinpath("owner-javascript.json").write_text(json.dumps(profile))'
RUN python -c 'import json,pathlib; p=pathlib.Path("/opt/function-builder"); profile=json.loads(p.joinpath("matrix.json").read_text())["profiles"]["python"]; allowance=profile["evidence"]["januaryAlphaAllowance"]; assert allowance["compiler"]["image"] == "ghcr.io/gntik-ai/falcone-python-alpha-compiler@sha256:d8c54a30e451fe5b96d44755b8fe8d05175ac91d8fa3a635763512ee398e31f4"; assert allowance["sourceBuilds"] is False and allowance["securityQualified"] is False; p.joinpath("owner.json").write_text(json.dumps(profile)); p.joinpath("matrix.json").unlink()'
ENV PYTHONDONTWRITEBYTECODE=1
USER 65532:65532
WORKDIR /work
ENTRYPOINT ["python", "-I", "-B", "/opt/function-builder/builder.py"]
