// Binding-free maintenance release served by the protected deployment workflow.
const message = 'NNTune is temporarily unavailable.';
const page = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>${message}</title>
<style>
:root {
  color-scheme: light dark;
  font-family: Figtree, system-ui, sans-serif;
  --background: #f7f8fb;
  --foreground: #141824;
  --surface: #fff;
  --border: #dfe3ee;
}
@media (prefers-color-scheme: dark) {
  :root {
    --background: #0b0d12;
    --foreground: #f2f4f8;
    --surface: #141824;
    --border: #262d40;
  }
}
body { background: var(--background); color: var(--foreground); }
main {
  max-inline-size: 30rem; margin: clamp(2rem, 8vw, 6rem) auto; padding: 1.5rem;
  background: var(--surface); border: 1px solid var(--border);
  border-radius: .75rem;
}
h1 { margin: 0; font-size: clamp(1.75rem, 1.2rem + 2vw, 2.5rem); line-height: 1.1; }
</style>
</head>
<body><main><h1>${message}</h1></main></body>
</html>`;

export default {
  fetch(request) {
    const accept = request.headers.get('accept') ?? '';
    const html = accept.split(',').some((range) => {
      const [type, ...parameters] = range.toLowerCase().split(';');
      if (type.trim() !== 'text/html') return false;
      const quality = parameters.map((parameter) => parameter.trim()).find((parameter) => parameter.startsWith('q='));
      const weight = quality === undefined ? 1 : Number(quality.slice(2));
      return weight > 0 && weight <= 1;
    });
    return new Response(html ? page : `${message}\n`, {
      status: 503,
      headers: {
        'cache-control': 'no-store',
        'content-type': html ? 'text/html; charset=utf-8' : 'text/plain; charset=utf-8',
        'x-robots-tag': 'noindex',
        vary: 'Accept',
      },
    });
  },
};
