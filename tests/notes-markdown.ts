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
for(const body of [
  "  intro\n  indented", "  **bold**", "   a **b**", "  # Header", " > quote",
  "a  \n   **bold**", "a\n\tb", "> a\n>    b", "- one\n  - two\n      three",
  "[a][b]\n\n[b]: /p?x&amp;y", "[a](x?x=1&amp;y=2 \"&copy;\")","[a](<foo&amp;bar>)",
  "![A](img?size=4&amp;x=1 \"&amp;\")", "![a  \nb](x)", "[x](x?a=1&#38;b=2)",
  "https://example.net/&amp;&copy;", "https://example.net/?a=1&b=2&amp;", "https://foo/&amp;.",
  "a@b.c,a@b.c", "x@b.io+test@example.org", "foo @abc x@y.z", "a@b.c_foo", "a@b.c_",
  "- [ ]", "- [ ] ", "- [ ]  word", "- [x]\n- [ ] text", "before\n\n  indented",
  "<me@localhost> www.example.com", "https://ex.org/a&amp;b?x=a&amp;z=4",
  "  first\n  second", "- [ ] a\n- [x]", "<https://ex.org/a&amp;b>",

  "a\r\nb\r\n\r\nc", "one\rtwo\r\rthree", "x\n\n\n\ny", "a\n    code", "    line1\n    line2\n\nnext",
  "~~two~~ ~one~", "*italics* **strong** ***both***", "foo_bar_baz", "a ~ b ~ c", "A <kbd>Ctrl</kbd> & <code>x && y</code>",
  "- [ ] open\n  - [x] nested\n  - [ ] second\n- [x] done", "- a\n    b\n    c", "1. first\n2. second\n   1. nested\n   2. last",
  "- a\n  > quote\n- b", "- a\n  \n  paragraph\n- b", "- x\n\n  ~~~js\n  x()\n  ~~~\n\n- y",
  "3. [ ] third\n4. [x] fourth", "- [X] a\n    more\n\n- [ ] b", "- [ ] \n- [x] ", "- [ ] first\n\n  details\n\n- [x] done",
  "- parent\n  - first\n  - second\n- next", "> - one\n> - two", "> quote\n> > deeper\n> still here",
  "## header\n<div>one</div>\n\npara", "before\n\n<!-- note -->\n\nafter", "<div>raw</div>\n\n**bold**", "x\n<br>\ny",
  "<kbd>http://a.example, a@b.com</kbd>", "a <code>**strong**</code>", "inline &amp; and &lt; &gt;",
  "![**A** & \u0060B\u0060](image.png)", "![a\nb](a)", "![a <i>label</i>](img)", "[![Alt](pic)](target)",
  "[a](<https://ex.org/a b> \"A &amp; B\")", "[link](x?a=1&amp;b=2)", "[foo][r]\n\n[r]: /url \"Title\"",
  "q | r\n:-|:-\n| a | b |\n\nnext", "A|B\n---|---\n1|2\n3|4\n", "a|b\n---|---\nhello",
  "~~~ts\nfoo\n\n\n~~~", "~~~ts\n\n~~~", "~~~ts\n\nfoo\n~~~", "~~~ts\nfoo\n\n", "~~~\r\nline\r\n~~~",
  "a\n---\nnext", "https://example.org/a?x=1&y=2", "www.example.org,me@example.org", "foo@site.org,bar@site.org",
  "me@example.org;https://example.org", "a@example.org,b@example.org,c@example.org", "x@y.invalid.", "A+B@example.co.uk",
  "www.a.net and www.b.org", "abcwww.example.org", "nothttps://a.org", "https://example.com/a(b(c)d)e", "https://ex.org/a(b",
  "https://example.org/&amp;", "https://host/foo_bar_baz", "see https://example.com/test).", "http://localhost:3000/a?q=b#c",
  "ftp://files.test/a.zip", "http://[::1]:8080/path", "example.com", "example@test.io_","foo@example.org--","a@b.c/d",
  "alice@example.org; bob@example.org","me@localhost","<me@localhost>","<https://example.org?a&b>",
])cases.add(body);
for(const content of ["plain","**bold** and *italic*","<kbd>Ctrl</kbd> + C","demo@team.example", "www.test.org","[page](https://a.org/?a=1&amp;b=2)", "![alt *text*](a.svg)", "~~gone~~", "A &amp; B"]){
  for(const [prefix,suffix] of [
    ["  ",""],["## ",""],["- [ ] ","\n- [x] finished"],["1. ","\n2. next"],["> ","\n> end"],
    ["- parent\n  - ","\n- next"],["- checklist\n  - [ ] ","\n  - [x] done"],
    ["- a\n    ",""],["- a\n\n  ",""],["a\n  ",""],["a  \n  ",""],
    ["| What | Status |\n|:-|--:|\n| "," | ready |"],["<div>\n","\n</div>"],
  ]) cases.add(prefix+content+suffix);
}
for (const addr of ["me@example.com", "a@b.c", "john+tag@department.example.org", "foo-bar@team.dev"]) {
  for (const sep of [",", ";", " / ", "\n"," and "," • "])cases.add(addr+sep+"you@work.org");
}
for(const alt of ["![inner](icon)", "before ![inner](icon) after", "[caption](page)", "a &amp; b", "**a**\n_b_"]){
  cases.add("!["+alt+"](cover)");
  cases.add("[!["+alt+"](cover)](destination)");
}
for(const body of [
  "| A | B |\n|---|---|\n| x\\|y | \u0060a\\|b\u0060 |",
  "|A|B|\n|:-|:-:|\n|a|b|\n|c|d|\n\n**end**",
  "a | b\n---|---\n[link](https://a.org) | &copy;",
  "x\n\n> [!NOTE]\n> hi\n> **bold**",
  "x\n\n---\n\nend",
  "## Title\n\n- [x] **done**\n- [ ] next\n\n> block\n\n---\n\nlast",
  "<details>\n<summary>info</summary>\n\n**yes**\n\n</details>",
  "first\n\n<!-- comment -->\n\nsecond",
  "line\n\n---\n\n# Title",
  "long\n\n  > nested\n  > next\n",
  "a\n\n    four spaces\n    line 2\n",
  "a\n\n  ~~~rust\n  let x = 1;\n  ~~~\n",
  "Visit https://example.com/a?foo=bar&cat=fox\nor https://example.net",
  "foo  \n    bar",
  "foo\\\n    bar",
  "---\ntitle: Test\n---\n\nHello",
])cases.add(body);
for(const prefix of ["- ","1. ","- [ ] ","- [x] ","> ","- a\n  - ","> - [ ] "]){
 for(const [line,next] of [["first","second"],["**first**","second"],["a","- next"],["a","> quote"],["a","1. next"],["first","  - child"],["first","    - child"],["first","  - [x] child"],["first","  paragraph"],["first","    nested"],["first","      code"]]){
   for(const sep of ["\n","\n\n"])cases.add(prefix+line+sep+next);
 }
}
for(const body of [
  "- [ ] a\n- [x] b\n\n  details", "- [ ] a\n\n  details\n- [x] b",
  "- [ ] a\n\n  details\n\n- [x] b", "- [x] a\n\n  details\n- [x] b\n\n- [ ] c",
  "- [x] a\n\n  details\n  - [x] nested", "- [x] a\r\n\r\n  details",
  "  ~~~rust\n x\n   b\n  ~~~", "  \u0060\u0060\u0060rust\n  let x = true;\n  \u0060\u0060\u0060",
  "> - a\n    - child\n    - next","> a\n>     text", "1. a\n b\n  c\n   d",
])cases.add(body);
// Notes pasted from browsers, issue trackers and documentation.
for(const suffix of [
  "a(b(c)d)", "a(b(c)d)e", "a((b))", "a(b)c(d)", "a(b).", "a)b", "a(b", "a(b?x=1",
  "a)", "a...", "a(b))", "(b)&copy;", "(b)&copy;.", "a&amp;&copy;!", "a&#38;", "a&b;",
  "a?view=full&x=1", "a?x=1&amp;y=2", "a?x=&copy;!", "a#frag", "a[1]", "a_b_c",
  "a~b~c", "a%20b", "q=🍎", "a—b", "a+b", "a$5", "a|b", "a'bc", "a,https://b.org",
]){
  const url="https://example.org/"+suffix;
  for(const [left,right] of [["",""],["See (","), now."],["- [ ] ",""],["**","**"],["<",">"]])cases.add(left+url+right);
}
for(const body of [
  "Read <https://example.org/?q=a&amp;b=2> now", "https://example.org&lt;test&gt;",
  "See <https://example.org/über> and [a](https://a.org/über)", "https://example.org/test(foo(bar))",
  "https://example.org/a_b_c?x=3&y=4", "https://example.org/?tags[]=one&tags[]=two",
  "email:user@team.test", "abc.DEF+tag@test.org.", "😄user@example.org", "foo..bar@example.com",
  "mailto:name@example.org", "https://a.org/foo@example.org", "foo@a.b@c.d", "WWW.EXAMPLE.ORG/path",
  "[site](https://example.org/é?q=%20)", "www.example.org/?abc=42&token=foo.", "foo@example.com!",
])cases.add(body);
for(const text of ["a < b & c", "A &amp; B", "example@test.org", "www.example.org", "**bold**", "x < y", "a & b", "a 'quote'", "A > B", "x ~~a~~ y"]){
 for(const tag of ["kbd","code","a","span","samp","strong","mark","del","tt","script","pre"]){
   cases.add("Use <"+tag+">"+text+"</"+tag+"> now.");
   cases.add("Use <"+tag+">"+text+"</"+tag+">\n\n"+text);
 }
}
for(const s of ["\\*","\\_","\\~","\\!","\\&","\\<","\\>","\\'","\\\"","\\[","\\]","\\#","\\:","\\.","\\\\","\\|","\\(","\\)","\\+","\\-","\\$","\\@","\\%","\\^"]){
 for(const text of [s, "A"+s+"B","[a"+s+"b](url)", "![a"+s+"b](img)", "https://example.org/a"+s+"b", "foo"+s+"bar@example.org"]) cases.add(text);
}
for(const body of [
  "user\\@example.org", "user@example\\.org", "https\\://example.org", "www\\.example.org",
  "www.example.org/a\\_b and foo\\@bar.org", "https://example.org/a\\_b\\*c", "a\\&amp;b",
  "See <a href='/'>foo\\@example.org</a>", "[foo\\@example.org](/page)",
  "![foo\\@example.org](img)", "\u0060foo\\@example.org\u0060", "~~~\nfoo\\@example.org\n~~~",
  "A | B\n---|---\nhttps://example.org/a\\|b | foo\\@example.org",
  "\\_user@example.org", "\\+user@example.org", "\\.user@example.org",
  "**foo\\@bar.org**", "x\\&copy; y", "Check <a href='/'>example@test.org</a> now.",
]) cases.add(body);
for(const tag of ["<a>","<a href='url'>","<A HREF='url'>","<a\thref='url'>","<a\nhref='url'>","<a name='top'>","<code>","<kbd>"]){
 for(const s of ["www.demo.org","foo\\@example.org","\\&amp;", "https://example.org/a\\_b","a\\<b"])cases.add("Before "+tag+s+(tag.toLowerCase().startsWith("<a")?"</a>":tag.replace("<","</"))+" after");
}
for(const prefix of ["- ","1. ","## ","  ","> ","","- [ ] "]){
 for(const s of ["\\&amp;","a\\@example.com","a\\\\@example.com","https://example.org/x\\.","https://example.org/\\_","https://example.org/\\*a\\*","www.example.org/\\#abc","C:\\\\docs\\\\notes", "foo\\_bar@demo.test","http\\://a.com","\\_bob\\_@mail.example", "hello\\!","\\*literal\\*"])cases.add(prefix+s);
}
for(const body of ["[a\\&amp;b](/x)","![a\\&amp;b](/x)","<https://ex.org/a\\_b>","<https://ex.org/a\\&amp;b>","[https://ex.org/a\\_b](/x)","[foo\\@bar.org](/x)"])cases.add(body);
for(const mark of ["*","_"]){
 for(const a of [1,2,3,4]){
   for(const b of [1,2,3,4]){
     const left=mark.repeat(a),right=mark.repeat(b);
     for(const x of [left+"bold"+left+" and "+right+"italic"+right,"~~"+right+"word"+right+"~~","~"+right+"word"+right+"~"])cases.add(left+x+left);
   }
 }
}
for(const text of ["**bold** and *italic*", "~~**a**~~", "*one* and **two**", "**one** or *two* or **three**"]){
 for(const marker of ["*","**","_","__","~~","~"])cases.add(marker+text+marker);
}
for(const content of ["***bold** and *italic**","****bold** and *italic***","**~~**a**~~**","**one* and **two***","**A *new* and ~~old~~ term**","**a ~~first~~ *second* ~~third~~**", "**foo*bar*baz**","__foo_bar_baz__","__école_été_hiver__","**un *été* très chaud**","**a *b* c ~d~**","**a *b* c ~~d~~**"]){
 for(const [a,b] of [["",""],["- [x] ",""],["## ",""],["Read "," now."],["[","](url)"],["![","](img)"],["\u0060","\u0060"],["A|B\n---|---\n","|OK"],["> ",""]])cases.add(a+content+b);
}
for(const marker of ["*","_"]){
 for(const n of [1,2,3,4,5,6]){
   const run=marker.repeat(n);
   for(const body of ["word","a phrase","~~word~~","~a phrase~","naïve"]){
     cases.add("!["+run+body+run+"](icon)");
   }
 }
}
// The caption renderer reads each top-level token's text. Formatting
// inside that token belongs to the caption, including the delimiters.
for(const text of [
  "a _quiet_ moment", "a **bright** day", "Café ~~closed~~ today", "~~old~~ & _new_",
  "a `code` sample", "a <b>bold</b> label", "Hello, **世界**!", "a \\*literal\\*",
  "one &amp; two", 'a "quoted" word', "a _second_\nline", "a **bold** & <br> _light_"
]){
  for(const label of ["**"+text+"**","_"+text+"_","~~"+text+"~~","~"+text+"~",
                       "["+text+"](page)","!["+text+"](icon)"]){
    cases.add("![Before "+label+" after](cover)");
    cases.add("- [ ] !["+label+"](icon)");
  }
}
for(const body of ["_~~closed~~_", "_~~closed~~ and _open__", "*~~new~~ & *old**"]){
  cases.add("!["+body+"](cover 'title')");
  cases.add("[!["+body+"](cover)](destination)");
}
for(const text of ["_one_", "__one__", "one, two", "one & two", "one **and** two"]){
  const body="***"+text+"** and *three**";
  cases.add(body);
  cases.add("!["+body+"](cover)");
}
// Code copied from a nested document may be less indented than its fence.
for (const fence of ["~~~", "\u0060\u0060\u0060"]) {
  for (const indent of ["", " ", "  ", "   "]) {
    for (const line of ["x", " x", "  x", "   x", "    x", "\tx", " \tx", "  <a>&", "  one\n two\n   three"]) {
      const block = indent+fence+"ts\n"+line+"\n"+indent+fence;
      cases.add(block);
      cases.add("Before\n\n"+block+"\n\nAfter");
    }
  }
}
for(const indent of [" ", "  ", "   "]) {
  const ticks="\u0060".repeat(3);
  const open=indent+ticks+"rust";
  for(const end of [ticks, " "+ticks, indent+ticks+" ", ticks+"\u0060", ""]){
    for(const newline of ["\n","\r\n"]){
      cases.add([open, "  line"," x","\ty",end].join(newline));
    }
  }
}
for (const marker of ["- ", "1. ", "> - ", "- Plan\n  - "]) {
  for (const box of ["[ ]", "[x]", "[X]"]) {
    for (const suffix of [""," ","  ","\t"," todo","  todo","\titem"," # Plan", " > Plan"," - Plan"," ---"," **Plan**","\n  next","\n- later","\n\n- later"," \n- later", " \n\n- later"]) {
      cases.add(marker + box + suffix);
    }
  }
}
for (const box of ["[x]", "[ ]"]) {
  for (const nl of ["\n", "\r\n"]) {
    for (const gap of ["", " ", "  ", "\t"]) {
      for (const next of ["  next", "  - sub", "- more", nl+"- more", nl+"  more", "  **bold**", "  # Header"]) {
        cases.add("- "+box+gap+nl+next);
      }
    }
  }
}
for (const lang of ["c++","c#","ruby linenos","rust,no_run","html&amp;css","text/plain","a\\+","vue {1,2}"]) {
  cases.add("~~~"+lang+"\nint main() {}\n~~~");
}
for (const row of ["a | b","[x] | [ ]","**x** | _y_","a|","1. a|b","- a|b"]) {
  for(const prefix of ["","> ","- ", "1. "]) {
    const cont=prefix.startsWith(">") ? prefix : " ".repeat(prefix.length);
    cases.add(prefix+"Name | Phase\n"+cont+":---|:---:\n"+cont+row);
  }
}
console.log(JSON.stringify([...cases].map(body => [body, bodyToHtml(body, "markdown")])));
