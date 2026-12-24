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
    '<p><lnk>plain</lnk></p>',
    '<table><tr><td>a|b</td><td>c</td></tr><tr><td>d</td></tr></table>',
    '<div data-section-style="9"><ul><li>x</li></ul></div>',
    '<div data-section-style="5"><ul><ul><li>orphan</li></ul></ul></div>'
  ].map(body=>({html:wrap(body),title:'Title'})),
];
console.log(JSON.stringify(cases.map(c=>({...c,expected:htmlToCanvasMarkdown(c.html,c.title)}))));
