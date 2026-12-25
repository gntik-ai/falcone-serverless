"""Install the preview, digest-pinned .NET tools. Never used during a tenant build."""
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib

from install_js_tools import extract, fetch


def environment(destination, work):
    return {'PATH': str(destination / 'dotnet') + ':/usr/bin:/bin',
            'HOME': str(work / 'home'), 'DOTNET_ROOT': str(destination / 'dotnet'),
            'DOTNET_CLI_HOME': str(work / 'home'), 'DOTNET_NOLOGO': '1',
            'DOTNET_SYSTEM_GLOBALIZATION_INVARIANT': '1',
            'DOTNET_GENERATE_ASPNET_CERTIFICATE': 'false', 'DOTNET_SKIP_FIRST_TIME_EXPERIENCE': '1', 'DOTNET_CLI_TELEMETRY_OPTOUT': '1',
            'DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE': 'true', 'DOTNET_EnableDiagnostics': '0',
            'NUGET_PACKAGES': str(work / 'nuget'), 'NUGET_CERT_REVOCATION_MODE': 'offline',
            'WASI_SDK_PATH': str(destination / 'wasi_sdk'), 'TMPDIR': str(work / 'tmp')}


def config(destination):
    return ('<configuration><packageSources><clear/><add key="offline" value="' +
            str(destination / 'packages') + '"/></packageSources>'
            '<fallbackPackageFolders><clear/></fallbackPackageFolders></configuration>')


def checker(destination, source):
    work = destination / 'checker-source'
    work.mkdir(parents=True)
    (work / 'tmp').mkdir()
    shutil.copyfile(source, work / 'Checker.cs')
    (work / 'nuget.config').write_text(config(destination))
    (work / 'Check.csproj').write_text('''<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup>
<OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework><Nullable>enable</Nullable>
<TreatWarningsAsErrors>true</TreatWarningsAsErrors><EnableDefaultCompileItems>false</EnableDefaultCompileItems>
</PropertyGroup><ItemGroup><Compile Include="Checker.cs" />
<Reference Include="Microsoft.CodeAnalysis"><HintPath>$(MSBuildBinPath)/Roslyn/bincore/Microsoft.CodeAnalysis.dll</HintPath></Reference>
<Reference Include="Microsoft.CodeAnalysis.CSharp"><HintPath>$(MSBuildBinPath)/Roslyn/bincore/Microsoft.CodeAnalysis.CSharp.dll</HintPath></Reference>
</ItemGroup></Project>''')
    subprocess.run([str(destination / 'dotnet/dotnet'), 'build', str(work / 'Check.csproj'),
                    '-c', 'Release', '-o', str(destination / 'checker'), '--configfile',
                    str(work / 'nuget.config'), '--disable-build-servers', '-m:1'],
                   env=environment(destination, work), check=True)
    shutil.rmtree(work)


def main():
    pins = tomllib.loads(Path(sys.argv[1]).read_text())
    destination = Path(sys.argv[2]).resolve()
    (destination / 'packages').mkdir(parents=True)
    for key, pin in pins.items():
        data = fetch(pin)
        if pin['source'].endswith('.nupkg'):
            (destination / 'packages' / (pin['name'].lower() + '.' + pin['version'] + '.nupkg')).write_bytes(data)
        else:
            extract(data, destination / key, 0 if key == 'dotnet' else 1)
    project = Path(sys.argv[4]).read_text()
    project = '\n'.join(line for line in project.splitlines() if '<PackageReference Include="Microsoft.DotNet.ILCompiler.LLVM"' not in line) + '\n'
    (destination / 'Example.csproj').write_text(project)
    actual = subprocess.check_output([str(destination / 'dotnet/dotnet'), '--version'], text=True,
                                     env=environment(destination, destination)).strip()
    if actual != pins['dotnet']['version']:
        raise SystemExit('.NET SDK version mismatch')
    checker(destination, Path(sys.argv[3]))


if __name__ == '__main__':
    main()
