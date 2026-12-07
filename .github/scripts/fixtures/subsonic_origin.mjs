// A disposable, read-only origin for signed Stream reads and synthetic artwork.
const encoder = new TextEncoder();
const emptyHash = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855';
const hex = buffer => Array.from(new Uint8Array(buffer), byte => byte.toString(16).padStart(2, '0')).join('');

async function hmac(key, message) {
    const imported = await crypto.subtle.importKey('raw', key, { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
    return crypto.subtle.sign('HMAC', imported, encoder.encode(message));
}

async function signed(request, url, env, range) {
    const date = request.headers.get('x-amz-date') ?? '';
    if (!/^\d{8}T\d{6}Z$/.test(date) || request.headers.get('x-amz-content-sha256') !== emptyHash) return false;
    const time = Date.parse(`${date.slice(0, 4)}-${date.slice(4, 6)}-${date.slice(6, 8)}T${date.slice(9, 11)}:${date.slice(11, 13)}:${date.slice(13, 15)}Z`);
    if (!Number.isFinite(time) || Math.abs(Date.now() - time) > 60_000) return false;
    const day = date.slice(0, 8);
    const scope = `${day}/auto/s3/aws4_request`;
    const headers = `host;${range ? 'range;' : ''}x-amz-content-sha256;x-amz-date`;
    const canonical = `GET\n${url.pathname}\n${url.search.slice(1)}\nhost:${url.host}\n${range ? `range:${range}\n` : ''}x-amz-content-sha256:${emptyHash}\nx-amz-date:${date}\n\n${headers}\n${emptyHash}`;
    const hash = hex(await crypto.subtle.digest('SHA-256', encoder.encode(canonical)));
    let key = encoder.encode(`AWS4${env.S3_SECRET}`);
    for (const component of [day, 'auto', 's3', 'aws4_request']) key = await hmac(key, component);
    const signature = hex(await hmac(key, `AWS4-HMAC-SHA256\n${date}\n${scope}\n${hash}`));
    const expected = `AWS4-HMAC-SHA256 Credential=${env.S3_ID}/${scope}, SignedHeaders=${headers}, Signature=${signature}`;
    const supplied = request.headers.get('authorization') ?? '';
    return supplied.length === expected.length && crypto.subtle.timingSafeEqual(encoder.encode(supplied), encoder.encode(expected));
}

const missing = () => new Response(null, { status: 404 });

export default {
    async fetch(request, env) {
        if (request.method !== 'GET') return missing();
        const url = new URL(request.url);
        if (url.hostname === 'nntune-mb' && url.pathname === `/internal/art/release/${env.RELEASE}` &&
            ['?size=250', '?size=500', '?size=1200'].includes(url.search)) {
            const cover = await env.FIXTURES.get('subsonic-cover');
            return cover ? new Response(await cover.arrayBuffer(), { headers: { 'Content-Type': 'image/png' } }) : missing();
        }
        if (url.hostname !== env.ORIGIN_HOST) return missing();
        const media = url.pathname === `/${env.BUCKET}/${env.MEDIA_KEY}` && url.search === '?versionId=lane-media';
        const page = url.pathname === `/${env.BUCKET}/${env.PAGE_KEY}` && url.search === '?versionId=lane-page';
        const range = request.headers.get('range');
        const parsed = range?.match(/^bytes=(\d{1,6})-(\d{1,6})$/);
        if (!(media && parsed || page && range === null) || !await signed(request, url, env, range)) return missing();
        const stored = await env.FIXTURES.get(media ? 'subsonic-media' : 'subsonic-page');
        if (!stored) return missing();
        const data = await stored.arrayBuffer();
        const version = media ? 'lane-media' : 'lane-page';
        const headers = { 'x-amz-version-id': version, 'Cache-Control': 'no-store' };
        if (!media) return new Response(data, { headers: { ...headers, 'Content-Length': data.byteLength } });
        const first = Number(parsed[1]);
        const last = Number(parsed[2]);
        if (first > last || last >= data.byteLength) return new Response(null, { status: 416 });
        return new Response(data.slice(first, last + 1), { status: 206, headers: {
            ...headers, 'Content-Length': last - first + 1, 'Content-Range': `bytes ${first}-${last}/${data.byteLength}`,
        } });
    },
};
