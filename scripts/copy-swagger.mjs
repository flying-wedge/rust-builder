import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";

const source = join("node_modules", "swagger-ui-dist");
const destination = join("static", "swagger");
mkdirSync(destination, { recursive: true });

for (const file of [
  "swagger-ui.css",
  "swagger-ui-bundle.js",
  "swagger-ui-standalone-preset.js",
  "LICENSE",
  "NOTICE",
]) {
  const target = join(destination, file);
  mkdirSync(dirname(target), { recursive: true });
  copyFileSync(join(source, file), target);
}
console.log("copied Swagger UI assets to static/swagger");
