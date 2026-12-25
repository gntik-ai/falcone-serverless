"""Install the pinned Java build tools while the image is built; a source build never fetches.

usage: install_java_tools.py VERSIONS_TOML DESTINATION FALCONE_JAVA_TOOL_JAVA
"""
from pathlib import Path
import shutil
import subprocess
import sys
import time
import tomllib
import urllib.error

from install_js_tools import extract, fetch

# Parts of the JDK no build uses. lib/ct.sym (javac --release) and legal/ stay.
UNUSED = ('jmods', 'lib/src.zip', 'man', 'include', 'demo')


def download(pin, attempts=5, pause=20):
    """Maven Central answers 429 when asked too fast. A digest mismatch is never retried."""
    for attempt in range(1, attempts + 1):
        try:
            return fetch(pin)
        except (urllib.error.URLError, TimeoutError, ConnectionError):
            if attempt == attempts:
                raise
            time.sleep(pause * attempt)


def main():
    pins = tomllib.loads(Path(sys.argv[1]).read_text())
    destination, tool = Path(sys.argv[2]), Path(sys.argv[3])
    jdk = destination / 'jdk'
    extract(download(pins.pop('jdk')), jdk, 1)
    for unused in UNUSED:
        path = jdk / unused
        if path.is_dir():
            shutil.rmtree(path)
        else:
            path.unlink(missing_ok=True)
    library = destination / 'lib'
    library.mkdir(parents=True)
    for pin in pins.values():
        (library / pin['source'].rsplit('/', 1)[1]).write_bytes(download(pin))
    subprocess.run([str(jdk / 'bin/javac'), '-J-XX:-UsePerfData', '-Xlint:all', '-Werror', '-proc:none',
                    '-d', str(destination / 'tool'), '-cp', str(library / '*'), str(tool)], check=True)


if __name__ == '__main__':
    main()
