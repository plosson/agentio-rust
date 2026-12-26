import {htmlToCanvasMarkdown} from '../../src/plugins/slack/canvas-markdown';

const fixture=await Bun.file('../tests/plugins/slack/fixtures/canvas.html').text();
const wrap=(body:string)=>'<header>ignored</header><div class="quip-canvas-content">'+body+'</div><footer>ignored</footer>';
const cases=[
  {html:fixture}, {html:fixture,title:'This a test canvas'},
  ...[
    '', '<p></p>', '<h1>Other heading</h1><p>Body</p>',
    '<p>a\u200bb &amp; c</p>', '<p>a <blink>b</blink> c</p>',
    '<p><control><a>@U012</a></control></p>',
    '<p><control>hello</control> <control>again</control></p>',
    '<p class="prettyprint line">  top:<br>    nested:  x<br><br><br>        deep</p>',
    '<p>Review<strong> this </strong>today and <em> ship </em> now.</p>',
    '<p><span>First </span><span> second</span><br> next <br> last </p>',
    '<p>1. literal</p><p>-dash</p><p>+plus</p><p>===</p><p>~example~</p><p>#tag</p><p>! [link]</p>',
    '<p>Read <code>foo_`bar`</code> and <code>`raw`</code> or <code>a  +  b</code>.</p>',
    '<p><a href="https://example.org/a(b)" title="Guide"> Docs </a> and <lnk href="https://example.org/a(b)"> Slack </lnk></p>',
    '<p><img alt="a [b]" src="https://example.org/a(b)" title="Sample"></p>',
    '<ol start="3"><li>first</li><li>second<ul><li>child</li></ul></li></ol>',
    '<div data-section-style="5"><ul><li>first<ul><li>child</li></ul></li><li>last</li></ul></div>',
    '<p>Before</p><p><strong> </strong><em></em><u></u></p><p>After</p>',
    '<pre><code class="language-ts">const foo = 1;\n  test();\n</code></pre>',
    '<p class="prettyprint"><span>\u200b</span>x <br>  y</p>',
    '<blockquote><p>first</p><p>next</p></blockquote>',
    '<p><a href="https://example.org/a b" title="Say &quot;hi&quot;">here</a></p>',
    '<p># title</p><p>+ todo</p><p>~~~code</p><p>##team</p>',
    '<pre><code>before\n```\nafter</code></pre>',
    '<ul><li><p>One</p></li><li><p>Two</p></li></ul>',
    '<p><lnk>plain</lnk></p>',
    '<table><tr><td>a|b</td><td>c</td></tr><tr><td>d</td></tr></table>',
    '<div data-section-style="9"><ul><li>x</li></ul></div>',
    '<div data-section-style="5"><ul><ul><li>orphan</li></ul></ul></div>'
  ].map(body=>({html:wrap(body),title:'Title'})),
];
console.log(JSON.stringify(cases.map(c=>({...c,expected:htmlToCanvasMarkdown(c.html,c.title)}))));
