// First-promotion rollback target. The browser page is self-contained.
const message = 'NNTune is temporarily unavailable.';
const page = `<!doctype html>
<html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>${message}</title>
<style>
:root { color-scheme: light dark; font-family: Figtree, system-ui, sans-serif; }
body { background: light-dark(#f7f8fb, #0b0d12); color: light-dark(#141824, #f2f4f8); }
main {
  max-inline-size: 30rem; margin: clamp(2rem, 8vw, 6rem) auto; padding: 1.5rem;
  background: light-dark(#fff, #141824); border: 1px solid light-dark(#dfe3ee, #262d40);
  border-radius: .75rem;
}
h1 { margin: 0; font-size: clamp(1.75rem, 1.2rem + 2vw, 2.5rem); line-height: 1.1; }
</style>
<main><h1>${message}</h1></main></html>`;

export default {
  fetch(request) {
    const html = request.headers.get('accept')?.includes('text/html');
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
