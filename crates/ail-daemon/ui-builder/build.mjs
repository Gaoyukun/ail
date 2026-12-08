import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const EXTERNAL = ["react", "react/jsx-runtime", "react-dom", "react-dom/client", "@ail/ui-sdk"];
const MANIFEST = "manifest.json";
const SOURCE_ENTRY = "src/index.tsx";
const ENTRY = "entry.js";
const PUBLIC = "public";
const WRITTEN = ["entry", "styles", "files"];

function options(argv) {
  const known = new Set(["--dir", "--out", "--tools"]);
  const given = {};
  for (let i = 0; i < argv.length; i += 2) {
    if (!known.has(argv[i]) || i + 1 >= argv.length) {
      throw new Error(`usage: node build.mjs --dir <plugin directory> --out <output directory> [--tools <directory>]; got ${argv.join(" ")}`);
    }
    given[argv[i].slice(2)] = argv[i + 1];
  }
  if (!given.dir || !given.out) throw new Error("build.mjs needs --dir and --out");
  return given;
}

function files(root, prefix = "") {
  return readdirSync(join(root, prefix), { withFileTypes: true }).flatMap((entry) => {
    const path = prefix ? `${prefix}/${entry.name}` : entry.name;
    return entry.isDirectory() ? files(root, path) : [path];
  });
}

async function main() {
  const given = options(process.argv.slice(2));
  const dir = resolve(given.dir);
  const out = resolve(given.out);
  const tools = resolve(given.tools ?? dirname(fileURLToPath(import.meta.url)));
  const tool = createRequire(join(tools, "package.json"));
  const load = (name) => import(pathToFileURL(tool.resolve(name)).href);
  const manifest = JSON.parse(readFileSync(join(dir, MANIFEST), "utf8"));
  const written = WRITTEN.filter((key) => key in manifest);
  if (written.length > 0) {
    throw new Error(`${MANIFEST} of ${dir} gives ${written.join(", ")}; the builder writes them, the source leaves them out`);
  }
  const entry = join(dir, SOURCE_ENTRY);
  if (!existsSync(entry)) throw new Error(`${dir} has no ${SOURCE_ENTRY}; a source UI plugin starts there`);
  const publicDir = join(dir, PUBLIC);
  const { build } = await load("vite");
  const { default: react } = await load("@vitejs/plugin-react");
  const result = await build({
    configFile: false,
    root: dir,
    publicDir: existsSync(publicDir) ? publicDir : false,
    logLevel: "warn",
    plugins: [react()],
    define: { "process.env.NODE_ENV": JSON.stringify("production") },
    build: {
      outDir: out,
      emptyOutDir: true,
      copyPublicDir: true,
      target: "es2022",
      chunkSizeWarningLimit: 4096,
      lib: { entry, formats: ["es"], fileName: () => ENTRY, cssFileName: "style" },
      rolldownOptions: { external: EXTERNAL },
    },
  });
  const styles = [result]
    .flat()
    .flatMap((output) => output.output)
    .filter((item) => item.type === "asset" && item.fileName.endsWith(".css"))
    .map((item) => item.fileName)
    .sort();
  const built = files(out).sort();
  if (built.includes(MANIFEST)) throw new Error(`${PUBLIC}/${MANIFEST} of ${dir} would overwrite the ${MANIFEST} the builder writes`);
  const listed = Object.fromEntries(
    built.map((path) => {
      const bytes = readFileSync(join(out, path));
      return [path, { sha256: createHash("sha256").update(bytes).digest("hex"), bytes: bytes.length }];
    }),
  );
  writeFileSync(join(out, MANIFEST), `${JSON.stringify({ ...manifest, entry: ENTRY, styles, files: listed }, null, 2)}\n`);
}

main().catch((error) => {
  process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
  process.exit(1);
});
