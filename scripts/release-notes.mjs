// scripts/release-notes.mjs
// 从 .github/workflows/CHANGELOG.md 提取指定版本的更新说明，写入 GitHub Release 的 notes 文件。
// 用法：node scripts/release-notes.mjs [tag 或版本号] [输出文件]
//   tag/版本缺省取环境变量 TAG_NAME；输出文件缺省 release-notes.md。
// 匹配规则见 scripts/changelog-notes.mjs（精确版本 → 未发布 → 占位文案）。

import { writeFile } from "node:fs/promises";
import { readChangelogNotes } from "./changelog-notes.mjs";

const PLACEHOLDER = "（未提供更新说明，见 .github/workflows/CHANGELOG.md）";

const version = process.argv[2] || process.env.TAG_NAME || "";
const output = process.argv[3] || "release-notes.md";
const notes = await readChangelogNotes(
	new URL("../.github/workflows/CHANGELOG.md", import.meta.url),
	version,
);
await writeFile(output, notes || PLACEHOLDER, "utf8");
console.log(
	notes
		? `→ 更新说明已写入 ${output}（.github/workflows/CHANGELOG.md → ${version}）`
		: `⚠ 未命中 ${version || "版本"} 的更新说明段落，已写入占位文案：${output}`,
);
