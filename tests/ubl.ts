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
      return Array.from(raw.matchAll(/<([a-fA-F0-9]+)>\s*Tj/g), ([, hex]) => Buffer.from(hex,"hex").toString("latin1"));
    });
    assert.ok(text.length);
    return { text, ...page.getSize() };
  });
  return { pages, title: doc.getTitle(), author: doc.getAuthor(), creator: doc.getCreator(), producer: doc.getProducer() };
}
const dir = process.argv[2];
const expected = await renderUblXmlToPdf(await Bun.file(dir+"/input.xml").text());
const actual = await Bun.file(dir+"/output.pdf").bytes();
assert.deepEqual(await inspect(actual), await inspect(expected));
