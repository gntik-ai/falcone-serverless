"""Compile checkout-owned checkers when qualifying an overlay on an older image.

The published tool directories are read-only. Copy their small metadata and symlink the
pinned tool archives, then replace only the trusted checkers in the writable work volume.
"""
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path('/opt/function-builder')
OUT = Path('/work/overlay')
OUT.mkdir()
for source in ROOT.iterdir():
    if source.is_file():
        shutil.copyfile(source, OUT / source.name)
for language in ('go', 'java', 'dotnet', 'js', 'tools'):
    source = ROOT / language
    target = OUT / language
    if language in ('js', 'tools'):
        target.symlink_to(source, target_is_directory=True)
        continue
    target.mkdir()
    for child in source.iterdir():
        if child.name in ('tool', 'checker', 'inspect-go', 'stdlib.txt'):
            continue
        (target / child.name).symlink_to(child, target_is_directory=child.is_dir())
# The older check-go accepts its catalogue as input; mirror the new check_go.rs addition.
(OUT / 'go/stdlib.txt').write_text((ROOT / 'go/stdlib.txt').read_text() + '\nfalcone.local/go-profile/bindings\n')
sys.path.insert(0, str(OUT))
import install_go_tools
import install_dotnet_tools
(OUT / 'inspector.go').write_text(install_go_tools.INSPECTOR)
subprocess.run(['/usr/bin/env', 'HOME=/work', 'GOCACHE=/work/go-cache',
                str(ROOT / 'go/go/bin/go'), 'build', '-p=2', '-o',
                str(OUT / 'go/inspect-go'), str(OUT / 'inspector.go')], check=True)
(OUT / 'java/tool').mkdir()
subprocess.run([str(ROOT / 'java/jdk/bin/javac'), '--release', '21', '-proc:none',
                '-cp', str(ROOT / 'java/lib/*'), '-d', str(OUT / 'java/tool'),
                str(OUT / 'FalconeJavaTool.java')], check=True)
install_dotnet_tools.checker(OUT / 'dotnet', OUT / 'FalconeDotnetCheck.cs')
