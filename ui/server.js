const http = require('http');
const fs = require('fs');
const path = require('path');

const port = process.env.PORT || 5173;
const publicDir = path.join(__dirname, 'public');

const contentTypes = {
  '.html': 'text/html; charset=UTF-8',
  '.js': 'text/javascript; charset=UTF-8',
  '.css': 'text/css; charset=UTF-8',
  '.png': 'image/png',
  '.svg': 'image/svg+xml',
  '.ico': 'image/x-icon',
};

function safePath(requestUrl) {
  const cleanUrl = requestUrl.split('?')[0].split('#')[0];
  const filePath = cleanUrl === '/' ? '/index.html' : cleanUrl;
  const resolvedPath = path.normalize(path.join(publicDir, filePath));
  if (!resolvedPath.startsWith(publicDir)) {
    return null;
  }
  return resolvedPath;
}

const server = http.createServer((req, res) => {
  const filePath = safePath(req.url || '/');
  if (!filePath) {
    res.writeHead(400);
    res.end('Bad request');
    return;
  }
  fs.readFile(filePath, (err, data) => {
    if (err) {
      res.writeHead(404);
      res.end('Not found');
      return;
    }
    const ext = path.extname(filePath).toLowerCase();
    res.writeHead(200, {
      'Content-Type': contentTypes[ext] || 'application/octet-stream',
      'Cache-Control': 'no-store',
    });
    res.end(data);
  });
});

server.listen(port, () => {
  console.log(`UI dev server running at http://localhost:${port}`);
});
