"""Install digest-verified Go tools at image build time; never fetch during a source build."""
from pathlib import Path
import io
import tarfile
import zipfile
import subprocess
import sys
import tempfile
import tomllib

from install_js_tools import extract, fetch


# Trusted parser only: source is never loaded as a native Go package or executed.
INSPECTOR = r'''package main

import (
	"encoding/json"
	"go/ast"
	"go/parser"
	"go/scanner"
	"go/token"
	"go/types"
 "strconv"
	"os"
	"strings"
)

func count(fields *ast.FieldList) int {
	if fields == nil {
		return 0
	}
	n := 0
	for _, field := range fields.List {
		if len(field.Names) == 0 {
			n++
		} else {
			n += len(field.Names)
		}
	}
	return n
}
func main() {
	result := map[string]any{}
	files := token.NewFileSet()
	file, err := parser.ParseFile(files, os.Args[1], nil, parser.AllErrors)
	if err != nil {
		line := 1
		if list, ok := err.(scanner.ErrorList); ok && len(list) > 0 {
			line = list[0].Pos.Line
		}
		result = map[string]any{"code": "SYNTAX_ERROR", "message": "Invalid Go syntax", "line": line}
	} else {
        aliases := map[string]bool{}
        for _, spec := range file.Imports {
            path, _ := strconv.Unquote(spec.Path.Value)
            if path == "falcone.local/go-profile/bindings" {
                alias := "falcone"
                if spec.Name != nil { alias = spec.Name.Name }
                aliases[alias] = true
                os.WriteFile("capability-package", []byte("1"), 0600)
            }
        }
        ast.Inspect(file, func(node ast.Node) bool {
            name := ""
            if selector, ok := node.(*ast.SelectorExpr); ok {
                if qualifier, ok := selector.X.(*ast.Ident); ok && qualifier.Obj == nil && aliases[qualifier.Name] {
                    name = selector.Sel.Name
                }
            }
            if id, ok := node.(*ast.Ident); ok && id.Obj == nil && aliases["."] { name = id.Name }
            if name == "HTTP" { os.WriteFile("http-helper", []byte("1"), 0600) }
            if name == "Secret" { os.WriteFile("secret-helper", []byte("1"), 0600) }
            return true
        })
		valid := false
		for _, decl := range file.Decls {
			if fn, ok := decl.(*ast.FuncDecl); ok && fn.Body == nil {
				json.NewEncoder(os.Stdout).Encode(map[string]any{"code": "WASM-UNSUPPORTED-API", "message": "Function declarations require a body", "line": files.Position(fn.Pos()).Line})
				return
			}
		}
		line := files.Position(file.Name.Pos()).Line
		for _, decl := range file.Decls {
			fn, ok := decl.(*ast.FuncDecl)
			if !ok || fn.Name.Name != "Main" || fn.Recv != nil {
				continue
			}
			line = files.Position(fn.Pos()).Line
			if fn.Type.TypeParams != nil || count(fn.Type.Params) != 1 || count(fn.Type.Results) != 2 {
				continue
			}
			last := fn.Type.Results.List[len(fn.Type.Results.List)-1].Type
			errorType, ok := last.(*ast.Ident)
			_, variadic := fn.Type.Params.List[0].Type.(*ast.Ellipsis)
			valid = ok && errorType.Name == "error" && !variadic
		}
		if file.Name.Name != "main" || !valid {
			result = map[string]any{"code": "ENTRYPOINT_NOT_FOUND", "message": "Expected package main with func Main(T) (R, error)", "line": line}
		}
		// The glue shares package main. Keep its private names and the builtins it uses
		// outside tenant control; local shadowing of builtins in Main is harmless.
		reserved := token.NoPos
        reservedMessage := "Reserved wrapper identifier or package-level builtin shadowing"
		ast.Inspect(file, func(node ast.Node) bool {
            if declared, ok := node.(*ast.TypeSpec); ok && declared.Name.Name == "Falcone" {
                reserved = declared.Pos()
                reservedMessage = "The reserved type name Falcone is not supported in a Function"
            }
			if id, ok := node.(*ast.Ident); ok && strings.HasPrefix(id.Name, "falcone") && id.Name != "falcone" {
				if reserved == token.NoPos || id.Pos() < reserved {
					reserved = id.Pos()
				}
			}
			return true
		})
		for name, obj := range file.Scope.Objects {
			if types.Universe.Lookup(name) != nil && (reserved == token.NoPos || obj.Pos() < reserved) {
				reserved = obj.Pos()
			}
		}
		if reserved != token.NoPos {
			result = map[string]any{"code": "WASM-UNSUPPORTED-API", "message": reservedMessage, "line": files.Position(reserved).Line}
		}
	}
	json.NewEncoder(os.Stdout).Encode(result)
}
'''


def replace_once(path, anchor, replacement):
    text = path.read_text()
    if text.count(anchor) != 1:
        raise SystemExit('pinned TinyGo log hook anchor changed')
    path.write_text(text.replace(anchor, replacement))


def instrument(tinygo):
    # Route fmt, log, os.Stdout/os.Stderr and builtin print/println through one guest-local
    # sink. This is trusted compiler glue, not a new host call. The sink uses WIT logging.
    syscall = tinygo / 'src/syscall/libc_wasip2.go'
    anchor = 'func writeStream(stream *wasiStream, buf *byte, count uint, offset int64) int {\n'
    replace_once(syscall, anchor,
                 '//go:linkname falconeWrite main.falconeWrite\nfunc falconeWrite([]byte)\n\n' + anchor +
                 '\tfalconeWrite(unsafe.Slice(buf, count))\n\treturn int(count)\n}\n\n' +
                 'func falconeUnusedWriteStream(stream *wasiStream, buf *byte, count uint, offset int64) int {\n')
    runtime = tinygo / 'src/runtime/runtime_tinygowasmp2.go'
    replace_once(runtime, 'func putchar(c byte) {\n',
                 '//go:linkname falconeByte main.falconeByte\nfunc falconeByte(byte)\n\n' +
                 'func putchar(c byte) { falconeByte(c) }\n\nfunc falconeUnusedPutchar(c byte) {\n')


def install_go(pin, proxy, destination):
    """Use the separately digest-pinned proxy transport; retain qualification identity.

    Compare the executable with the Go archive pinned by qualification, after verifying
    both archives. Failure to fetch or verify either archive fails the image build.
    """
    if pin['version'] != proxy['version']:
        raise SystemExit('Go proxy version does not match qualification')
    official = fetch(pin)
    with tarfile.open(fileobj=io.BytesIO(official), mode='r:gz') as archive:
        expected = archive.extractfile('go/bin/go').read()
    del official
    with zipfile.ZipFile(io.BytesIO(fetch(proxy))) as archive:
        if archive.read(proxy['prefix'] + 'bin/go') != expected:
            raise SystemExit('Go proxy bin/go does not match qualification archive')
        for member in archive.infolist():
            if not member.filename.startswith(proxy['prefix']):
                raise SystemExit('invalid Go proxy archive prefix')
            relative = member.filename[len(proxy['prefix']):]
            path = Path(relative)
            if not relative:
                continue
            if path.is_absolute() or '..' in path.parts or (member.external_attr >> 16) & 0o170000 not in (0, 0o100000, 0o040000):
                raise SystemExit('invalid Go proxy archive path or type')
            target = destination / path
            if member.is_dir():
                target.mkdir(parents=True, exist_ok=True)
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(archive.read(member))
                target.chmod(0o755 if (member.external_attr >> 16) & 0o111 else 0o644)


def main():
    pins = tomllib.loads(Path(sys.argv[1]).read_text())
    destination = Path(sys.argv[2])
    for key in ('tinygo', 'wasm_tools'):
        extract(fetch(pins[key]), destination / key, 1)
    proxy = tomllib.loads(Path(__file__).with_name('go-proxy.toml').read_text())
    install_go(pins['go'], proxy, destination / 'go')
    instrument(destination / 'tinygo')
    env = {'PATH': str(destination / 'go/bin') + ':/usr/bin:/bin',
           'GOROOT': str(destination / 'go'), 'HOME': '/tmp',
           'GOTOOLCHAIN': 'local', 'GOPROXY': 'off', 'GOSUMDB': 'off', 'GOWORK': 'off'}
    with tempfile.TemporaryDirectory(prefix='go-inspector-') as directory:
        work = Path(directory)
        source = work / 'inspect.go'
        source.write_text(INSPECTOR)
        subprocess.run([str(destination / 'go/bin/go'), 'build', '-trimpath',
                        '-o', str(destination / 'inspect-go'), str(source)],
                       env={**env, 'CGO_ENABLED': '0', 'GOCACHE': str(work / 'cache')}, check=True)
    catalogue = subprocess.check_output([str(destination / 'go/bin/go'), 'list', 'std'], env=env)
    (destination / 'stdlib.txt').write_bytes(catalogue)
    for command, expected in (
        ([str(destination / 'go/bin/go'), 'version'], 'go version go1.26.11 linux/amd64'),
        ([str(destination / 'tinygo/bin/tinygo'), 'version'], 'tinygo version 0.44.0 '),
        ([str(destination / 'wasm_tools/wasm-tools'), '--version'], 'wasm-tools 1.258.3'),
    ):
        if not subprocess.check_output(command, env=env, text=True).strip().startswith(expected):
            raise SystemExit('Go tool version mismatch')


if __name__ == '__main__':
    main()
