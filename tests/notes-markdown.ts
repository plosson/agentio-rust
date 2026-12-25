import { existsSync } from "node:fs";
import { bodyToHtml } from "../../src/plugins/notes/client";
if (!existsSync("/.dockerenv")) throw Error("Run in Docker");

const cases = new Set([
  "WWW.test.org", "foo@bar", "a@b.c", "https://", "https://example.org/a(b)c.",
  "\u0060&amp;\u0060", "~~~\n&amp;\n~~~", "a &unknown; &foo_bar; &a123; &#000000000;",
  "- # Heading", "- ~~~js\n  foo\n  ~~~", "- <div>HTML</div>", "> # hi",
  "- > hi", "<kbd>a & b</kbd>", "go to <a href='/'>https://example.org</a> now",
  "A &amp; B &copy; &nbsp; &#123; &#x1F600; &unknown;",
  "'one' < two & three > four", "a\rb\r\nc", "hello\n---",
  "~~deleted~~ and ~gone~", "a\\\nb", "a  \nb", "a\nb",
  "![**bold** and *italic*](a.png)", "![a & b](a.png \"caption\")",
  "<a href=\"/\">www.example.com</a>", "<code>www.example.com & x</code>",
  "<https://foo.test/a?x=1&b=2>", "<user@foo.test>",
  "- [X] done\n- [ ] later", "- [ ] a\n\n- [x] b", "- one\n\n- two",
  "1. review\n   - [ ] check\n   - [x] fix", "> first\n>\n> second",
  "~~~rust ignore\nlet s = \"abc\";\n~~~", "~~~\n~~~", "~~~\na\n\n~~~",
  "a\n\n<div>html</div>\n\nb", "A|B\n:-|-:\n1|2",
]);
for (const url of ["https://example.com/a_(b)", "www.example.com", "demo+tag@example.org", "ftp://files.example.org/pub", "HTTPS://example.org", "https://example.org/été?q=a&b=x%20y"]) {
  for (const [before, after] of [["", ""], ["Read ", "."], ["(", ")"], ["See: ", "?!"], ["“", "”"], ["**", "**"], ["- ", ""], ["> ", ""], ["[", "](page)"], ["\u0060", "\u0060"]])
    cases.add(before + url + after);
}
for (const target of ["https://example.org/été", "/a%20b", "/a?b=1&c=2", "/[foo]", "/a|b", "<a b>", "#section", "mailto:test@example.org"])
  for (const prefix of ["", "!"])
    for (const title of ["", ' "Title & more"'])
      cases.add(prefix + "[item](" + target + title + ")");
console.log(JSON.stringify([...cases].map(body => [body, bodyToHtml(body, "markdown")])));
