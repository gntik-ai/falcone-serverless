// Trusted Java build step: static checks, javac (--release 21, -proc:none) and TeaVM.
// The user's source is parsed and compiled, never loaded or run.
// usage: FalconeJavaTool WORK_DIRECTORY BRIDGE_JAVA TEAVM_LIBRARY_DIRECTORY
// Writes WORK/diagnostic as "CODE<TAB>line<TAB>construct" for a user mistake, else WORK/out/teavm.js.
import com.sun.source.tree.CompilationUnitTree;
import com.sun.source.tree.IdentifierTree;
import com.sun.source.tree.MemberReferenceTree;
import com.sun.source.tree.MemberSelectTree;
import com.sun.source.tree.MethodTree;
import com.sun.source.tree.Tree;
import com.sun.source.util.JavacTask;
import com.sun.source.util.TreePath;
import com.sun.source.util.TreePathScanner;
import com.sun.source.util.Trees;
import java.io.File;
import java.io.IOException;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import javax.lang.model.element.Element;
import javax.lang.model.element.ElementKind;
import javax.lang.model.element.Modifier;
import javax.lang.model.element.PackageElement;
import javax.lang.model.element.TypeElement;
import javax.tools.Diagnostic;
import javax.tools.DiagnosticCollector;
import javax.tools.JavaFileObject;
import javax.tools.StandardJavaFileManager;
import javax.tools.ToolProvider;
import org.teavm.backend.javascript.JSModuleType;
import org.teavm.diagnostics.Problem;
import org.teavm.model.BasicBlock;
import org.teavm.model.ClassHolder;
import org.teavm.model.ClassHolderTransformer;
import org.teavm.model.ClassHolderTransformerContext;
import org.teavm.model.MethodDescriptor;
import org.teavm.model.MethodHolder;
import org.teavm.model.MethodReference;
import org.teavm.model.Program;
import org.teavm.model.ValueType;
import org.teavm.model.Variable;
import org.teavm.model.instructions.ExitInstruction;
import org.teavm.model.instructions.InvocationType;
import org.teavm.model.instructions.InvokeInstruction;
import org.teavm.tooling.TeaVMTargetType;
import org.teavm.tooling.TeaVMTool;
import org.teavm.vm.TeaVMOptimizationLevel;

public final class FalconeJavaTool {
    private static final Set<String> PROCESS = Set.of(
            "java.lang.ProcessBuilder", "java.lang.Process", "java.lang.ProcessHandle");
    private static final Set<String> THREADS = Set.of(
            "java.lang.Thread", "java.lang.ThreadGroup", "java.util.Timer", "java.util.TimerTask");
    private static final Set<String> CONCURRENT = Set.of(
            "Executor", "Executors", "ExecutorService", "ScheduledExecutorService", "ThreadPoolExecutor",
            "ScheduledThreadPoolExecutor", "ForkJoinPool", "ForkJoinTask", "ForkJoinWorkerThread",
            "RecursiveTask", "RecursiveAction", "CountedCompleter", "CompletableFuture", "CompletionService",
            "ExecutorCompletionService", "ThreadFactory", "SubmissionPublisher", "StructuredTaskScope");
    private static final Set<String> FILES = Set.of(
            "java.io.File", "java.io.FileInputStream", "java.io.FileOutputStream", "java.io.FileReader",
            "java.io.FileWriter", "java.io.RandomAccessFile", "java.io.FileDescriptor");
    private static final Set<String> SOCKETS = Set.of(
            "Socket", "ServerSocket", "DatagramSocket", "DatagramPacket", "MulticastSocket", "InetAddress",
            "Inet4Address", "Inet6Address", "InetSocketAddress", "URL", "URLConnection", "HttpURLConnection",
            "URLClassLoader", "NetworkInterface");
    private static final Set<String> BY_NAME = Set.of(
            "forName", "getClassLoader", "getMethod", "getMethods", "getDeclaredMethod", "getDeclaredMethods",
            "getField", "getFields", "getDeclaredField", "getDeclaredFields", "getConstructor",
            "getConstructors", "getDeclaredConstructor", "getDeclaredConstructors", "newInstance");

    /** Present only when the build has plain settings. */
    private static final String SETTINGS = "FalconeSettings.java";

    /** TeaVM's System.getenv(name) always returns null; with settings it asks FalconeSettings. */
    public static final class SettingsTransformer implements ClassHolderTransformer {
        @Override
        public void transformClass(ClassHolder type, ClassHolderTransformerContext context) {
            if (!type.getName().equals("java.lang.System")) {
                return;
            }
            ValueType text = ValueType.object("java.lang.String");
            MethodHolder method = type.getMethod(new MethodDescriptor("getenv", text, text));
            Program program = new Program();
            program.createVariable();
            Variable name = program.createVariable();
            Variable value = program.createVariable();
            BasicBlock block = program.createBasicBlock();
            InvokeInstruction invoke = new InvokeInstruction();
            invoke.setType(InvocationType.SPECIAL);
            invoke.setMethod(new MethodReference("FalconeSettings", "get", text, text));
            invoke.setArguments(name);
            invoke.setReceiver(value);
            block.add(invoke);
            ExitInstruction exit = new ExitInstruction();
            exit.setValueToReturn(value);
            block.add(exit);
            method.setProgram(program);
        }
    }

    private static final class Refused extends RuntimeException {
        private static final long serialVersionUID = 1L;
        final String code;
        final long line;

        Refused(String code, long line, String construct) {
            super(construct);
            this.code = code;
            this.line = line;
        }
    }

    public static void main(String[] args) throws Exception {
        Path work = Path.of(args[0]);
        try {
            Map<String, Long> references = new HashMap<>();
            Set<String> userClasses = compileUser(work, references);
            if (references.containsKey("Falcone.http")) Files.writeString(work.resolve("http-helper"), "1");
            if (references.containsKey("Falcone.secret")) Files.writeString(work.resolve("secret-helper"), "1");
            compileBridge(work, Path.of(args[1]), Path.of(args[2]));
            translate(work, Path.of(args[2]), userClasses, references);
        } catch (Refused refused) {
            String construct = refused.getMessage().replaceAll("[^A-Za-z0-9_.,$<>()\\[\\] -]", "?");
            Files.writeString(work.resolve("diagnostic"),
                    refused.code + "\t" + refused.line + "\t"
                            + construct.substring(0, Math.min(200, construct.length())),
                    StandardCharsets.UTF_8);
        }
    }

    private static Set<String> compileUser(Path work, Map<String, Long> references) throws IOException {
        Files.writeString(work.resolve("Falcone.java"), """
public final class Falcone {
 public static final class Response {
  public final int status; public final java.util.Map<String,String> headers; public final byte[] body;
  private Response(int status, java.util.Map<String,String> headers, byte[] body) {
   this.status = status; this.headers = headers; this.body = body;
  }
  public String text() { return null; }
 }
 public static Response http(String method, String url, java.util.Map<String,String> headers, byte[] body) { return null; }
 public static String secret(String name) { return null; }
}
""");
        var compiler = ToolProvider.getSystemJavaCompiler();
        var diagnostics = new DiagnosticCollector<JavaFileObject>();
        Path classes = Files.createDirectories(work.resolve("classes"));
        Path empty = Files.createDirectories(work.resolve("empty"));
        try (StandardJavaFileManager files =
                compiler.getStandardFileManager(diagnostics, Locale.ROOT, StandardCharsets.UTF_8)) {
            // The class path is empty: no TeaVM, JSO or other library is visible to the source.
            JavacTask task = (JavacTask) compiler.getTask(null, files, diagnostics,
                    List.of("--release", "21", "-proc:none", "-encoding", "UTF-8", "-implicit:none",
                            "-classpath", empty.toString(), "-sourcepath", empty.toString(),
                            "-d", classes.toString()),
                    null, files.getJavaFileObjects(work.resolve("Function.java"), work.resolve("Falcone.java")));
            List<CompilationUnitTree> units = new ArrayList<>();
            task.parse().forEach(units::add);
            refuseErrors(diagnostics);
            Set<String> userClasses = new java.util.HashSet<>();
            for (CompilationUnitTree unit : units) {
                if (!unit.getSourceFile().getName().endsWith("Function.java")) continue;
                new TreePathScanner<Void, Void>() {
                    @Override public Void visitClass(com.sun.source.tree.ClassTree tree, Void unused) {
                        if (tree.getSimpleName().contentEquals("Falcone")) {
                            throw new Refused("WASM-UNSUPPORTED-API", line(Trees.instance(task), unit, tree), "The reserved class name " + tree.getSimpleName());
                        }
                        return super.visitClass(tree, unused);
                    }
                }.scan(unit, null);
            }
            task.analyze();
            refuseErrors(diagnostics);
            Trees trees = Trees.instance(task);
            for (CompilationUnitTree unit : units) {
                if (!unit.getSourceFile().getName().endsWith("Function.java")) continue;
                if (unit.getPackage() != null) {
                    throw new Refused("ENTRYPOINT_NOT_FOUND",
                            line(trees, unit, unit.getPackage()), "a package declaration");
                }
                for (Tree type : unit.getTypeDecls()) {
                    Element element = trees.getElement(TreePath.getPath(unit, type));
                    if (element instanceof TypeElement declared) {
                        String name = declared.getQualifiedName().toString();
                        if (name.startsWith("Falcone")) {
                            throw new Refused("WASM-UNSUPPORTED-API", line(trees, unit, type),
                                    "The reserved class name " + name);
                        }
                        userClasses.add(name);
                    }
                }
                new Rules(trees, unit, references).scan(unit, null);
            }
            if (!userClasses.contains("Function")) {
                throw new Refused("ENTRYPOINT_NOT_FOUND", 1, "class Function");
            }
            task.generate();
            refuseErrors(diagnostics);
            return userClasses;
        }
    }

    private static void refuseErrors(DiagnosticCollector<JavaFileObject> diagnostics) {
        for (var diagnostic : diagnostics.getDiagnostics()) {
            if (diagnostic.getKind() == Diagnostic.Kind.ERROR) {
                long line = Math.max(1, diagnostic.getLineNumber());
                if ("compiler.err.doesnt.exist".equals(diagnostic.getCode())) {
                    throw new Refused("IMPORT_NOT_AVAILABLE", line, "An imported package");
                }
                throw new Refused("SYNTAX_ERROR", line, "Invalid Java source or type");
            }
        }
    }

    private static long line(Trees trees, CompilationUnitTree unit, Tree tree) {
        long position = trees.getSourcePositions().getStartPosition(unit, tree);
        return position < 0 ? 1 : unit.getLineMap().getLineNumber(position);
    }

    /** Refusals, decided from what javac resolved, not from the text. */
    private static final class Rules extends TreePathScanner<Void, Void> {
        private final Trees trees;
        private final CompilationUnitTree unit;
        private final Map<String, Long> references;

        Rules(Trees trees, CompilationUnitTree unit, Map<String, Long> references) {
            this.trees = trees;
            this.unit = unit;
            this.references = references;
        }

        @Override
        public Void visitMethod(MethodTree method, Void unused) {
            if (method.getModifiers().getFlags().contains(Modifier.NATIVE)) {
                throw new Refused("WASM-NATIVE-LIBRARY", line(trees, unit, method), "A native method");
            }
            return super.visitMethod(method, unused);
        }

        @Override
        public Void visitIdentifier(IdentifierTree tree, Void unused) {
            check(tree);
            return super.visitIdentifier(tree, unused);
        }

        @Override
        public Void visitMemberSelect(MemberSelectTree tree, Void unused) {
            check(tree);
            return super.visitMemberSelect(tree, unused);
        }

        @Override
        public Void visitMemberReference(MemberReferenceTree tree, Void unused) {
            check(tree);
            return super.visitMemberReference(tree, unused);
        }

        private void check(Tree tree) {
            Element element = trees.getElement(getCurrentPath());
            if (element == null) {
                return;
            }
            long line = line(trees, unit, tree);
            if (element instanceof PackageElement pkg) {
                String name = pkg.getQualifiedName().toString();
                // Only an on-demand import names a package on its own.
                if (getCurrentPath().getParentPath().getLeaf() instanceof MemberSelectTree parent
                        && parent.getIdentifier().contentEquals("*")) {
                    refusePackage(name + ".", line);
                }
                return;
            }
            Element owner = element;
            while (owner != null && !(owner instanceof TypeElement)) {
                owner = owner.getEnclosingElement();
            }
            if (!(owner instanceof TypeElement type)) {
                return;
            }
            String name = type.getQualifiedName().toString();
            String member = element.getKind() == ElementKind.METHOD ? element.getSimpleName().toString() : "";
            references.putIfAbsent(name, line);
            if (!member.isEmpty()) {
                references.putIfAbsent(name + "." + member, line);
            }
            refusePackage(name, line);
            String simple = name.substring(name.lastIndexOf('.') + 1);
            if (PROCESS.contains(name) || name.equals("java.lang.Runtime") && member.equals("exec")) {
                throw new Refused("WASM-PROCESS-SPAWN", line, name);
            }
            if ((name.equals("java.lang.System") || name.equals("java.lang.Runtime"))
                    && (member.equals("load") || member.equals("loadLibrary"))) {
                throw new Refused("WASM-NATIVE-LIBRARY", line, name + "." + member);
            }
            if (THREADS.contains(name)
                    || name.startsWith("java.util.concurrent.") && CONCURRENT.contains(simple)
                    || name.equals("java.lang.Object") && (member.equals("wait") || member.startsWith("notify"))
                    || FILES.contains(name)
                    || name.startsWith("java.net.") && SOCKETS.contains(simple)) {
                throw new Refused("WASM-UNSUPPORTED-API", line, member.isEmpty() ? name : name + "." + member);
            }
            if (name.equals("java.lang.ClassLoader")
                    || name.equals("java.lang.Class") && BY_NAME.contains(member)) {
                throw new Refused("WASM-UNSUPPORTED-API", line, "Reflection by name");
            }
        }

        private void refusePackage(String name, long line) {
            if (name.startsWith("java.lang.foreign.")) {
                throw new Refused("WASM-NATIVE-LIBRARY", line, "java.lang.foreign");
            }
            for (String prefix : List.of("java.lang.reflect.", "java.lang.invoke.MethodHandle",
                    "java.util.ServiceLoader", "java.nio.file.", "java.nio.channels.", "java.net.http.",
                    "javax.net.")) {
                if (name.startsWith(prefix)) {
                    throw new Refused("WASM-UNSUPPORTED-API", line, name.replaceAll("\\.$", ""));
                }
            }
        }
    }

    private static List<File> libraries(Path directory) throws IOException {
        try (var found = Files.list(directory)) {
            return found.filter(path -> path.toString().endsWith(".jar"))
                    .sorted(Comparator.comparing(Path::toString)).map(Path::toFile).toList();
        }
    }

    private static void compileBridge(Path work, Path bridge, Path library) throws Exception {
        var compiler = ToolProvider.getSystemJavaCompiler();
        var diagnostics = new DiagnosticCollector<JavaFileObject>();
        Path classes = work.resolve("classes");
        var classPath = new StringBuilder(classes.toString());
        List<Path> sources = new ArrayList<>(List.of(bridge, bridge.resolveSibling("Falcone.java")));
        Path settings = work.resolve(SETTINGS);
        if (Files.exists(settings)) {
            sources.add(settings);
        }
        libraries(library).forEach(jar -> classPath.append(File.pathSeparatorChar).append(jar));
        try (var files = compiler.getStandardFileManager(diagnostics, Locale.ROOT, StandardCharsets.UTF_8)) {
            boolean compiled = compiler.getTask(null, files, diagnostics,
                    List.of("--release", "21", "-proc:none", "-encoding", "UTF-8",
                            "-classpath", classPath.toString(), "-d", classes.toString()),
                    null, files.getJavaFileObjectsFromPaths(sources)).call();
            if (!compiled) {
                // The bridge is fixed; it fails only when Function.main(Map<String, Object>) does not fit.
                throw new Refused("ENTRYPOINT_NOT_FOUND", 1,
                        "public static Object main(Map<String, Object> params)");
            }
        }
    }

    private static void translate(Path work, Path library, Set<String> userClasses,
            Map<String, Long> references) throws Exception {
        List<File> classPath = new ArrayList<>();
        classPath.add(work.resolve("classes").toFile());
        classPath.addAll(libraries(library));
        URL[] urls = new URL[classPath.size()];
        for (int i = 0; i < urls.length; i++) {
            urls[i] = classPath.get(i).toURI().toURL();
        }
        try (var loader = new URLClassLoader(urls, FalconeJavaTool.class.getClassLoader())) {
            TeaVMTool tool = new TeaVMTool();
            tool.setClassLoader(loader);
            tool.setClassPath(classPath);
            tool.setMainClass("FalconeBridge");
            if (Files.exists(work.resolve(SETTINGS))) {
                tool.getTransformers().add(SettingsTransformer.class.getName());
            }
            tool.setTargetType(TeaVMTargetType.JAVASCRIPT);
            tool.setJsModuleType(JSModuleType.ES2015);
            tool.setObfuscated(true);
            tool.setStrict(true);
            // The smallest module of the three levels: the component has little room below 18 MiB.
            tool.setOptimizationLevel(TeaVMOptimizationLevel.ADVANCED);
            tool.setSourceMapsFileGenerated(false);
            tool.setDebugInformationGenerated(false);
            tool.setTargetDirectory(work.resolve("out").toFile());
            tool.setTargetFileName("teavm.js");
            tool.generate();
            List<Problem> problems = tool.getProblemProvider().getSevereProblems();
            if (!problems.isEmpty()) {
                throw missing(problems, userClasses, references);
            }
        }
    }

    /** TeaVM's first complaint in the user's source: the missing name and its line. */
    private static Refused missing(List<Problem> problems, Set<String> userClasses,
            Map<String, Long> references) {
        Refused first = null;
        for (Problem problem : problems) {
            Object[] params = problem.getParams();
            String name = params.length > 0 ? String.valueOf(params[0]) : "A Java class or method";
            var location = problem.getLocation();
            boolean user = location != null && location.getMethod() != null
                    && userClasses.contains(location.getMethod().getClassName().split("\\$")[0]);
            long line = user && location.getSourceLocation() != null
                    ? location.getSourceLocation().getLine() : 0;
            if (line <= 0) {
                String owner = name.replaceAll("\\(.*", "");
                line = references.getOrDefault(owner,
                        references.getOrDefault(owner.replaceAll("\\.[^.]*$", ""), 0L));
            }
            Refused refused = new Refused("IMPORT_NOT_AVAILABLE", Math.max(1, line), name);
            if (line > 0) {
                return refused;
            }
            first = first == null ? refused : first;
        }
        return first;
    }
}
