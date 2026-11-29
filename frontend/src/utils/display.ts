/** 与 Rust `logic::truncate_chars` 一致：截断到 max 个字符，超出以 `...` 结尾（按 Unicode 字符计）。 */
export function truncate_chars(text: string, max: number): string {
  if ([...text].length > max) {
    const head = [...text].slice(0, max).join("");
    return `${head}...`;
  }
  return text;
}
