// Trusted Roslyn checker. Parse/resolve source, never emit or load a tenant assembly.
using System;
using System.IO;
using System.Linq;
using System.Text.Json;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;

class FalconeDotnetCheck {
    static void Main(string[] args) {
        var tree = CSharpSyntaxTree.ParseText(File.ReadAllText(args[0]), path: "Function.cs");
        var root = tree.GetRoot();
        void Reject(string code, SyntaxNode node, string message) {
            Console.Write(JsonSerializer.Serialize(new { code, line = tree.GetLineSpan(node.Span).StartLinePosition.Line + 1, message }));
        }
        // Reject branch selection so the checker and Release build see the same source.
        foreach (var trivia in root.DescendantTrivia(descendIntoTrivia: true)) {
            if (trivia.GetStructure() is IfDirectiveTriviaSyntax or ElifDirectiveTriviaSyntax or DefineDirectiveTriviaSyntax or UndefDirectiveTriviaSyntax) {
                Reject("WASM-UNSUPPORTED-API", trivia.GetStructure()!, "Conditional compilation is not supported in a Function"); return;
            }
            if (trivia.GetStructure() is ReferenceDirectiveTriviaSyntax reference) {
                Reject("WASM-PACKAGE-NOT-IN-CATALOGUE", reference, "#r is not supported"); return;
            }
        }
        var syntax = tree.GetDiagnostics().FirstOrDefault(d => d.Severity == DiagnosticSeverity.Error);
        if (syntax != null) {
            Console.Write(JsonSerializer.Serialize(new { code = "SYNTAX_ERROR", line = syntax.Location.GetLineSpan().StartLinePosition.Line + 1, message = "Invalid C# syntax (" + syntax.Id + ")" })); return;
        }
        var references = Directory.GetFiles(args[1], "*.dll").Select(p => MetadataReference.CreateFromFile(p));
        var helper = CSharpSyntaxTree.ParseText("""
public static class Falcone {
 public sealed record Response(ushort Status, System.Collections.Generic.Dictionary<string,string> Headers, byte[] Body) {
  public string Text => System.Text.Encoding.UTF8.GetString(Body);
 }
 public static Response Http(string method, string url, System.Collections.Generic.Dictionary<string,string> headers, byte[] body) => throw new System.NotSupportedException();
 public static string Secret(string name) => throw new System.NotSupportedException();
}
""");
        var compilation = CSharpCompilation.Create("Check", new[] { tree, helper }, references,
            new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary, allowUnsafe: true, nullableContextOptions: NullableContextOptions.Enable));
        var model = compilation.GetSemanticModel(tree);
        foreach (var node in root.DescendantNodes()) {
            string? construct = null;
            string code = "WASM-UNSUPPORTED-API";
            if (node is UnsafeStatementSyntax or PointerTypeSyntax or FunctionPointerTypeSyntax or StackAllocArrayCreationExpressionSyntax or ImplicitStackAllocArrayCreationExpressionSyntax
                || node.ChildTokens().Any(t => t.IsKind(SyntaxKind.UnsafeKeyword) || t.IsKind(SyntaxKind.ExternKeyword))) {
                construct = "unsafe or native code"; code = "WASM-NATIVE-LIBRARY";
            }
            var symbol = model.GetSymbolInfo(node).Symbol;
            if (symbol is IAliasSymbol alias) symbol = alias.Target;
            var name = symbol?.ToDisplayString(SymbolDisplayFormat.CSharpErrorMessageFormat) ?? "";
            var type = symbol as INamedTypeSymbol ?? symbol?.ContainingType;
            var full = type?.ToDisplayString() ?? (symbol is INamespaceSymbol ? "" : name);
            if (full is "System.Runtime.InteropServices.DllImportAttribute" or "System.Runtime.InteropServices.LibraryImportAttribute") {
                construct = "DllImport or LibraryImport"; code = "WASM-NATIVE-LIBRARY";
            } else if (full == "System.Diagnostics.Process" || full.StartsWith("System.Diagnostics.Process.")) {
                construct = "Process"; code = "WASM-PROCESS-SPAWN";
            } else if (full == "System.Net" || full.StartsWith("System.Net.")
                || full == "System.Reflection.Emit" || full.StartsWith("System.Reflection.Emit.")
                || full.StartsWith("System.Threading.Thread")
                || full.StartsWith("System.Threading.Timer")
                || full == "System.Threading.PeriodicTimer"
                || full == "System.Threading.SemaphoreSlim" && symbol?.Name is "Wait" or "WaitAsync"
                || full == "System.Threading.CancellationTokenSource" && (symbol is IMethodSymbol { MethodKind: MethodKind.Constructor, Parameters.Length: > 0 } || symbol?.Name == "CancelAfter")
                || full == "System.Threading.Tasks.Parallel"
                || full.StartsWith("System.Threading.Tasks.TaskFactory") && symbol?.Name == "StartNew"
                || full == "System.Threading.Tasks.Task" && symbol?.Name is "Run" or "Delay"
                || full.StartsWith("System.IO.") && full is not ("System.IO.TextWriter" or "System.IO.StringWriter"
                    or "System.IO.TextReader" or "System.IO.StringReader" or "System.IO.MemoryStream"
                    or "System.IO.Stream" or "System.IO.SeekOrigin")
                || full == "System.Console" && symbol?.Name is "SetOut" or "SetError" or "OpenStandardOutput" or "OpenStandardError" or "OpenStandardInput") {
                construct = "Ambient I/O, threads, waiting or reflection emit";
            }
            if (node is BaseNamespaceDeclarationSyntax || node is IdentifierNameSyntax id && id.Identifier.ValueText.StartsWith("Falcone") && id.Identifier.ValueText != "Falcone") {
                construct = node is BaseNamespaceDeclarationSyntax ? "Namespace declarations" : "Reserved wrapper identifier";
            }
            if (node is BaseTypeDeclarationSyntax declaration && declaration.Identifier.ValueText == "Falcone") {
                construct = "The reserved class name Falcone";
            }
            if (full == "Falcone" && symbol is IMethodSymbol && symbol.Name is "Http" or "Secret") {
                File.WriteAllText(symbol.Name == "Http" ? "http-helper" : "secret-helper", "1");
            }
            if (construct != null) { Reject(code, node, construct + " is not supported in a Function"); return; }
        }
        var errors = compilation.GetDiagnostics().Where(d => d.Severity == DiagnosticSeverity.Error).ToArray();
        if (errors.Length != 0) {
            var error = errors[0];
            Console.Write(JsonSerializer.Serialize(new { code = "SYNTAX_ERROR", line = error.Location.GetLineSpan().StartLinePosition.Line + 1, message = "Invalid C# source or type (" + error.Id + ")" })); return;
        }
        var warning = compilation.GetDiagnostics().FirstOrDefault(d => d.Severity == DiagnosticSeverity.Warning);
        if (warning != null) {
            Console.Write(JsonSerializer.Serialize(new { code = "SYNTAX_ERROR", line = warning.Location.GetLineSpan().StartLinePosition.Line + 1, message = "C# compiler warnings are not supported (" + warning.Id + ")" })); return;
        }
        var function = compilation.GetTypeByMetadataName("Function");
        var main = function?.GetMembers("Main").OfType<IMethodSymbol>().FirstOrDefault(m => m.IsStatic && m.DeclaredAccessibility == Accessibility.Public
            && !m.IsGenericMethod && m.Parameters.Length == 1 && m.Parameters[0].RefKind == RefKind.None
            && m.Parameters[0].Type.ToDisplayString() == "System.Text.Json.Nodes.JsonObject"
            && m.ReturnType.ToDisplayString().TrimEnd('?') == "System.Text.Json.Nodes.JsonNode");
        if (function?.IsStatic != true || function.DeclaredAccessibility != Accessibility.Public || main == null) {
            Reject("ENTRYPOINT_NOT_FOUND", root, "Expected public static class Function with public static JsonNode? Main(JsonObject p)"); return;
        }
        Console.Write("{}");
    }
}
