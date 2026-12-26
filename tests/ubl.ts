import { strict as assert } from "node:assert";
import { PDFDocument, PDFArray, PDFRawStream, decodePDFRawStream } from "pdf-lib";
import { renderUblXmlToPdf } from "../../src/plugins/falco/ubl-render";

async function inspect(data: Uint8Array) {
  const doc = await PDFDocument.load(data, { updateMetadata: false });
  const pages = doc.getPages().map(page => {
    const contents = page.node.Contents();
    const streams = contents instanceof PDFArray ? contents.asArray() : [contents];
    const text = streams.flatMap(ref => {
      const stream = doc.context.lookup(ref, PDFRawStream);
      const raw = Buffer.from(decodePDFRawStream(stream).decode()).toString("ascii");
      return Array.from(raw.matchAll(/\bBT\s+([\s\S]*?)\s+ET\b/g), ([,block]) => {
        const glyphs=block.match(/<([a-fA-F0-9]*)>\s*Tj/);
        if(!glyphs?.[1])return;
        const [,font,size]=block.match(/\/(\S+)\s+([\d.]+)\s+Tf/)!;
        const [,x,y]=block.match(/([-\d.]+)\s+([-\d.]+)\s+T[md]/)!;
        const [,color]=block.match(/([\d.]+\s+[\d.]+\s+[\d.]+)\s+rg/)!;
        return {value:Buffer.from(glyphs[1],"hex").toString("latin1"),bold:font==="B"||font.startsWith("Helvetica-Bold"),
          size:Number(size),color,x:Number(x),y:Number(y)};
      }).filter(t=>t!==undefined);
    });
    assert.ok(text.length);
    return { text, ...page.getSize() };
  });
  return { pages, title: doc.getTitle(), author: doc.getAuthor(), creator: doc.getCreator(), producer: doc.getProducer() };
}
const dir = process.argv[2];
const expected = await renderUblXmlToPdf(await Bun.file(dir+"/input.xml").text());
const actual = await Bun.file(dir+"/output.pdf").bytes();
const a=await inspect(actual),b=await inspect(expected);
assert.equal(a.pages.length,b.pages.length);
for(const [i,page] of b.pages.entries()){
  const native=a.pages[i];
  assert.equal(native.text.length,page.text.length,"text runs on page "+(i+1));
  for(const [j,run] of page.text.entries()){
    const item=native.text[j];
    for(const axis of ["x","y"] as const){
      assert(Math.abs(item[axis]-run[axis])<0.006,
        "Page "+(i+1)+", "+run.value+" "+axis+": "+item[axis]+" vs "+run[axis]);
      item[axis]=run[axis];
    }
    assert.deepEqual(item,run);
  }
}
assert.deepEqual(a,b);
