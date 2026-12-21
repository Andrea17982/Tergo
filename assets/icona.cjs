// Rigenera le risorse Windows e GUI a partire dal sorgente vettoriale.
const fs = require('node:fs');
const { Resvg } = require('@resvg/resvg-js');
const svg = fs.readFileSync('assets/tergo.svg');
const sizes = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];
const header = Buffer.alloc(6 + sizes.length * 16);
header.writeUInt16LE(1, 2);
header.writeUInt16LE(sizes.length, 4);
let offset = header.length;
const images = sizes.map((size, index) => {
    const image = new Resvg(svg, { fitTo: { mode: 'width', value: size } }).render();
    const png = image.asPng();
    if (size === 64) fs.writeFileSync('assets/tergo.rgba', image.pixels);
    const pos = 6 + 16 * index;
    header[pos] = header[pos + 1] = size % 256;
    header.writeUInt16LE(1, pos + 4);
    header.writeUInt16LE(32, pos + 6);
    header.writeUInt32LE(png.length, pos + 8);
    header.writeUInt32LE(offset, pos + 12);
    offset += png.length;
    return png;
});
fs.writeFileSync('assets/tergo.ico', Buffer.concat([header, ...images]));

// GitHub richiede un banner autonomo, quindi incorpora il disegno nel file SVG.
const hero = fs.readFileSync('assets/hero.svg', 'utf8').replaceAll('\r\n', '\n');
const body = svg.toString().replaceAll('\r\n', '\n').split('</title>')[1].split('</svg>')[0].trimEnd();
const group = '<g transform="translate(45 38) scale(.15625)">' +
    body.replace(/\n  /g, '\n    ') + '\n  </g>';
const marker = /<!-- Icona Spazio -->\s*<g [\s\S]*?<\/g>/;
if (!marker.test(hero)) throw Error('Sezione Icona Spazio assente nel banner');
fs.writeFileSync('assets/hero.svg', hero.replace(marker, '<!-- Icona Spazio -->\n  ' + group));
