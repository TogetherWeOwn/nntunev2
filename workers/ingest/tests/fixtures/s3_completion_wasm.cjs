'use strict';

const assert = require('node:assert/strict');
const { readFile } = require('node:fs/promises');
const { join } = require('node:path');
const { test } = require('node:test');
const {
  s3_completion_test: complete, s3_completion_file_selection_test: resumeAfterSelection,
  s3_presign_part_test: presign,
  s3_programmatic_list_parts_test: confirmProgrammaticParts,
  s3_programmatic_recovery_test: recoverProgrammatic,
  s3_programmatic_recovery_entry_test: recoverProgrammaticAtProvider,
  s3_programmatic_readback_entry_test: enrollProgrammatic,
  s3_fixture_retirement_test: retire,
  s3_multipart_delayed_status_test: completeWithDelayedStatus,
  s3_multipart_conflicting_status_test: completeWithConflictingStatus,
} = require('./ingest_wasm.cjs');
const {
  authorization, bucket, checksum, completionMarker, completionReceipt, initiatedId, initiatedQuery,
  initiationHeaders, initiationReceipt, mapId, mediaKey, sha256, sidecarKey, uploadQuery,
} = require('./s3_fixture_protocol.cjs');

const version = 'fixture-version+/=?';
const versionQuery = 'versionId=fixture-version%2B%2F%3D%3F';
const wireHeaderLength = 48;
const ciphertextLength = wireHeaderLength + 1 + 16;
const headHeaders = { 'x-amz-version-id': version, 'content-length': String(ciphertextLength) };
const transportFailure = 'Unconfirmed(None)';
const rejectedWith = (expected) => (error) => error === expected;

test('part URL signs the exact target and earliest bounded expiry', () => {
  for (const [credential, session, ttl] of [[47_000, 120_000, 47], [120_000, 21_000, 21], [450_000, 600_000, 300]]) {
    const [url, bytes, expires] = JSON.parse(presign(credential, session, false));
    const { origin, pathname, searchParams } = new URL(url);
    assert.equal(origin, 'https://fixture.test:8443');
    assert.equal(pathname, '/fixture-bucket/media/fixture');
    assert.equal(searchParams.get('uploadId'), 'upload+/=');
    assert.equal(searchParams.get('partNumber'), '1');
    const start = new Date(1_795_867_200_900).toISOString().slice(0, 19).replace(/[-:]/g, '') + 'Z';
    assert.equal(searchParams.get('X-Amz-Date'), start);
    assert.equal(searchParams.get('X-Amz-Expires'), String(ttl));
    assert.equal(expires, 1_795_867_200 + ttl);
    assert.equal(bytes, 65);
  }
  for (const args of [[0, 120_000, false], [120_000, 0, false], [120_000, 120_000, true]]) {
    assert.equal(JSON.parse(presign(...args)), null);
  }
});

test('programmatic recovery requires every original completion field', () => {
  assert.equal(recoverProgrammatic(''), true);
  for (const fault of ['configuration', 'length', 'checksum', 'marker', 'version']) {
    assert.equal(recoverProgrammatic(fault), false, fault);
  }
});

async function verifySignedRequest(request, method, query, operationHeaders, objectKey = mediaKey, targetBucket = bucket) {
  const path = `/${targetBucket}/${objectKey}`;
  assert.equal(request.url, `https://fixture.test:8443${path}${query ? `?${query}` : ''}`);
  assert.equal(request.method, method);
  assert.equal(request.redirect, 'manual');
  assert.equal(request.cache, 'default');
  assert.equal(request.headers.get('cache-control'), null);
  assert.equal(request.headers.get('pragma'), null);
  assert.equal(request.headers.get('accept-encoding'), 'identity');
  const body = Buffer.from(await request.arrayBuffer());
  const payload = sha256(body);
  const date = request.headers.get('x-amz-date');
  assert.match(date, /^\d{8}T\d{6}Z$/);
  const fields = {
    host: 'fixture.test:8443',
    'x-amz-content-sha256': payload,
    'x-amz-date': date,
    ...(operationHeaders ?? (method === 'PUT'
      ? { 'x-amz-checksum-sha256': checksum(body) } : { 'content-type': 'application/xml' })),
  };
  const names = Object.keys(fields).sort();
  for (const name of names.filter((value) => value !== 'host')) {
    assert.equal(request.headers.get(name), fields[name]);
  }
  assert.equal(request.headers.get('authorization'),
    authorization(method, path, query, fields, 'FIXTUREACCESS', 'fixture-secret', 'fixture-region'));
  return body;
}

const retirementBucket = 'nntunev2-private-fixtures-staging';

for (const mode of ['unversioned', 'versioned', 'corrupt', 'existing-page', 'corrupt-existing-page']) {
  test(`Kofra conditionally writes and verifies ${mode} media and pages`, async (t) => {
    const targetBucket = 'nntune-staging';
    const namespace = 'http://s3.amazonaws.com/doc/2006-03-01/';
    const providerVersion = mode === 'versioned' ? 'new-version' : null;
    const objectHeaders = (body, etag) => ({ etag, 'content-length': String(body.length),
      ...(providerVersion ? { 'x-amz-version-id': providerVersion } : {}) });
    let mediaPath;
    let pagePath;
    let ciphertext;
    let page;
    let conditionalCompletions = 0;
    let inspectedExistingPage = false;
    const existingPage = mode.endsWith('existing-page');
    t.mock.method(globalThis, 'fetch', async (request) => {
      const { pathname, search } = new URL(request.url);
      const key = pathname.slice(`/${targetBucket}/`.length);
      assert.match(key.split('/').at(-1), /^[0-9a-f]{64}$/);
      if (search === '?uploads=') {
        mediaPath = key;
        assert.ok(key.startsWith(`${mediaKey}/`));
        const headers = { 'x-amz-checksum-algorithm': 'SHA256', [completionMarker]: initiationHeaders[completionMarker] };
        await verifySignedRequest(request, 'POST', 'uploads=', headers, mediaPath, targetBucket);
        return new Response(initiationReceipt(targetBucket, mediaPath));
      }
      if (request.method === 'PUT' && search.startsWith('?partNumber=')) {
        ciphertext = await verifySignedRequest(request, 'PUT', search.slice(1), undefined, mediaPath, targetBucket);
        return new Response(null, { headers: { etag: '"part"' } });
      }
      if (request.method === 'POST') {
        const composite = conditionalCompletions++ === 0;
        const headers = { 'content-type': 'application/xml', 'if-none-match': '*',
          ...(composite ? { 'x-amz-checksum-type': 'COMPOSITE' } : {}) };
        const body = await verifySignedRequest(request, 'POST', initiatedQuery, headers, mediaPath, targetBucket);
        assert.equal(body.toString().includes('<ChecksumSHA256>'), composite);
        if (composite && !providerVersion) return new Response('<Error><Code>NotImplemented</Code></Error>', { status: 501 });
        const sum = `${checksum(Buffer.from(checksum(ciphertext), 'base64'))}-1`;
        return new Response(`<CompleteMultipartUploadResult xmlns="${namespace}"><Bucket>${targetBucket}</Bucket>`
          + `<Key>${mediaPath}</Key><ETag>&quot;media&quot;</ETag>`
          + `${composite ? `<ChecksumSHA256>${sum}</ChecksumSHA256>` : ''}</CompleteMultipartUploadResult>`,
          { headers: providerVersion ? { 'x-amz-version-id': providerVersion } : {} });
      }
      if (request.method === 'PUT') {
        pagePath = key;
        const bytes = Buffer.from(await request.clone().arrayBuffer());
        assert.equal(key, `${sidecarKey}/${sha256(bytes)}`);
        page = await verifySignedRequest(request, 'PUT', '', { 'if-none-match': '*',
          'x-amz-checksum-sha256': checksum(bytes) }, pagePath, targetBucket);
        if (existingPage) return new Response(null, { status: 412 });
        return new Response(null, { headers: { etag: '"page"',
          ...(providerVersion ? { 'x-amz-version-id': providerVersion } : {}) } });
      }
      const isMedia = key === mediaPath;
      const bytes = isMedia ? ciphertext : page;
      const query = providerVersion ? `versionId=${providerVersion}` : '';
      const headers = objectHeaders(bytes, isMedia ? '"media"' : '"page"');
      if (!isMedia && request.method === 'HEAD') {
        assert.ok(existingPage);
        assert.equal(inspectedExistingPage, false);
        inspectedExistingPage = true;
        await verifySignedRequest(request, 'HEAD', '', { 'x-amz-checksum-mode': 'ENABLED' }, pagePath, targetBucket);
        return new Response(null, { headers });
      }
      await verifySignedRequest(request, request.method, query, {}, isMedia ? mediaPath : pagePath, targetBucket);
      if (request.method === 'HEAD') return new Response(null, { headers });
      if ((mode === 'corrupt' && isMedia) || (mode === 'corrupt-existing-page' && !isMedia)) {
        const changed = Buffer.from(bytes);
        changed[changed.length - 1] ^= 1;
        return new Response(changed, { headers });
      }
      return new Response(bytes, { headers });
    });
    if (mode.startsWith('corrupt')) await assert.rejects(complete('readback-kofra'));
    else assert.match(await complete('readback-kofra'), /^kofra:[0-9a-f]{64}:"media":/);
    assert.equal(conditionalCompletions, providerVersion ? 1 : 2);
    assert.equal(inspectedExistingPage, existingPage);
    assert.ok(page, 'must publish the synthetic page before verifying the complete inventory');
  });
}

// Each refused mode and the refusal it must reach; a mock assertion failing instead fails the test.
const r2Refusals = {
  corrupt: 'Body(Content(Frame(DigestMismatch)))',
  overwritten: 'InvalidResponse',
  'replaced-before-read': 'Body(Response)',
  'ignored-if-match': 'Body(Response)',
  'corrupt-existing-page': 'Body(Content(Frame(Page(HashMismatch))))',
  versioned: 'Unconfirmed(None)',
  'other-prefix': 'Unconfirmed(None)',
};
for (const mode of ['valid', 'existing-page', ...Object.keys(r2Refusals)]) {
  test(`R2 preview writes once under pr7/ and reads only the pinned tag: ${mode}`, async (t) => {
    const targetBucket = 'nntunev2-preview-private';
    const prefix = 'pr7/';
    const namespace = 'http://s3.amazonaws.com/doc/2006-03-01/';
    const tags = { media: '"media"', page: '"page"' };
    let mediaPath;
    let pagePath;
    let ciphertext;
    let page;
    let completions = 0;
    let mediaHeads = 0;
    let conditionalReads = 0;
    let recoveryHeads = 0;
    let mockFailure;
    t.mock.method(globalThis, 'fetch', (request) => storage(request).catch((error) => {
      mockFailure ??= error;
      throw error;
    }));
    const storage = async (request) => {
      const { pathname, search } = new URL(request.url);
      assert.ok(pathname.startsWith(`/${targetBucket}/${prefix}`), pathname);
      const key = pathname.slice(`/${targetBucket}/${prefix}`.length);
      assert.match(key.split('/').at(-1), /^[0-9a-f]{64}$/);
      const signed = (method, query, headers, path) =>
        verifySignedRequest(request, method, query, headers, `${prefix}${path}`, targetBucket);
      if (search === '?uploads=') {
        mediaPath = key;
        assert.ok(key.startsWith(`${mediaKey}/`));
        await signed('POST', 'uploads=', { 'x-amz-checksum-algorithm': 'SHA256',
          [completionMarker]: initiationHeaders[completionMarker] }, mediaPath);
        return new Response(initiationReceipt(targetBucket, `${prefix}${mediaPath}`));
      }
      if (request.method === 'PUT' && search.startsWith('?partNumber=')) {
        ciphertext = await signed('PUT', search.slice(1), undefined, mediaPath);
        return new Response(null, { headers: { etag: '"part"' } });
      }
      if (request.method === 'POST') {
        completions += 1;
        const body = await signed('POST', initiatedQuery, { 'content-type': 'application/xml',
          'if-none-match': '*', 'x-amz-checksum-type': 'COMPOSITE' }, mediaPath);
        assert.ok(body.toString().includes('<ChecksumSHA256>'));
        const sum = `${checksum(Buffer.from(checksum(ciphertext), 'base64'))}-1`;
        const echoed = mode === 'other-prefix' ? `pr8/${mediaPath}` : `${prefix}${mediaPath}`;
        return new Response(`<CompleteMultipartUploadResult xmlns="${namespace}"><Bucket>${targetBucket}</Bucket>`
          + `<Key>${echoed}</Key><ETag>&quot;media&quot;</ETag><ChecksumSHA256>${sum}</ChecksumSHA256>`
          + '</CompleteMultipartUploadResult>',
          { headers: mode === 'versioned' ? { 'x-amz-version-id': 'fabricated' } : {} });
      }
      if (request.method === 'PUT') {
        pagePath = key;
        const bytes = Buffer.from(await request.clone().arrayBuffer());
        assert.equal(key, `${sidecarKey}/${sha256(bytes)}`);
        page = await signed('PUT', '', { 'if-none-match': '*', 'x-amz-checksum-sha256': checksum(bytes) }, pagePath);
        if (mode.endsWith('existing-page')) return new Response(null, { status: 412 });
        return new Response(null, { headers: { etag: tags.page } });
      }
      const isMedia = key === mediaPath;
      const bytes = isMedia ? ciphertext : page;
      const headers = { etag: isMedia ? tags.media : tags.page, 'content-length': String(bytes.length) };
      const ifMatch = request.headers.get('if-match');
      if (isMedia && request.method === 'HEAD' && ifMatch === null) {
        // Recovery after an unreadable receipt: the durable marker is missing, so nothing is pinned.
        await signed('HEAD', '', { 'x-amz-checksum-mode': 'ENABLED' }, mediaPath);
        recoveryHeads += 1;
        return new Response(null, { headers });
      }
      if (!isMedia && request.method === 'HEAD' && ifMatch === null) {
        // The only unconditional read: binding the page an earlier write already stored.
        assert.ok(mode.endsWith('existing-page'));
        await signed('HEAD', '', { 'x-amz-checksum-mode': 'ENABLED' }, pagePath);
        return new Response(null, { headers });
      }
      await signed(request.method, '', { 'if-match': isMedia ? '"media"' : '"page"' }, isMedia ? mediaPath : pagePath);
      conditionalReads += 1;
      if (isMedia && request.method === 'HEAD') {
        mediaHeads += 1;
        if (mode === 'overwritten') tags.media = '"overwritten"';
      }
      if (isMedia && request.method === 'GET' && mode === 'replaced-before-read') tags.media = '"replaced"';
      if (mode === 'ignored-if-match' && isMedia && request.method === 'GET') {
        return new Response(bytes, { headers: { ...headers, etag: '"replaced"' } });
      }
      if (ifMatch !== (isMedia ? tags.media : tags.page)) return new Response(null, { status: 412 });
      if (request.method === 'HEAD') return new Response(null, { headers });
      if ((mode === 'corrupt' && isMedia) || (mode === 'corrupt-existing-page' && !isMedia)) {
        const changed = Buffer.from(bytes);
        changed[changed.length - 1] ^= 1;
        return new Response(changed, { headers });
      }
      return new Response(bytes, { headers });
    };
    if (mode === 'valid' || mode === 'existing-page') {
      assert.match(await complete('readback-r2'), /^r2-preview:[0-9a-f]{64}:"media"$/);
      assert.ok(page, 'must publish the page before verifying the complete inventory');
    } else {
      await assert.rejects(complete('readback-r2'), rejectedWith(r2Refusals[mode]));
    }
    assert.equal(mockFailure, undefined);
    assert.equal(recoveryHeads, mode === 'other-prefix' ? 1 : 0);
    assert.equal(completions, 1);
    if (mode === 'overwritten') assert.equal(mediaHeads, 1);
    if (mode === 'valid') assert.equal(conditionalReads, 3);
  });
}

test('Kofra programmatic recovery checks the durable marker and observed identity with read-only HEAD', async (t) => {
  const address = sha256(Buffer.concat([Buffer.from('nntune-kofra-media-v1\0'), Buffer.alloc(230, 3), Buffer.alloc(32, 4)]));
  const valid = { 'content-length': String(5_244_160 + 65), etag: '"recovered"',
    [completionMarker]: initiationHeaders[completionMarker] };
  let headers = valid;
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    const body = await verifySignedRequest(request, 'HEAD', '', { 'x-amz-checksum-mode': 'ENABLED' },
      `${mediaKey}/${address}`, 'nntune-staging');
    assert.equal(body.length, 0);
    return new Response(null, { headers });
  });
  assert.equal(await recoverProgrammaticAtProvider('kofra'), `kofra:${address}:"recovered":`);
  headers = { ...valid, 'x-amz-version-id': 'retained' };
  assert.equal(await recoverProgrammaticAtProvider('kofra'), `kofra:${address}:"recovered":retained`);
  for (const [field, value] of [[completionMarker, 'different'], [completionMarker, undefined],
    ['etag', undefined], ['content-length', '65'], ['x-amz-checksum-sha256', 'incorrect']]) {
    headers = { ...valid };
    if (value === undefined) delete headers[field];
    else headers[field] = value;
    await assert.rejects(recoverProgrammaticAtProvider('kofra'), rejectedWith(transportFailure));
  }
  assert.equal(fetch.mock.callCount(), 7);
});

function listedParts(marker, numbers, next) {
  const parts = numbers.map((number) => `<Part><PartNumber>${number}</PartNumber>`
    + `<Size>${number === 13 ? 65 : 5_244_160}</Size><ETag>&quot;part-${number}&quot;</ETag>`
    + `<ChecksumSHA256>${Buffer.alloc(32, number).toString('base64')}</ChecksumSHA256></Part>`).join('');
  const cursor = next === undefined ? '' : `<NextPartNumberMarker>${next}</NextPartNumberMarker>`;
  return `<ListPartsResult><Bucket>${bucket}</Bucket><Key>${mediaKey}</Key><UploadId>fixture+/=?</UploadId>`
    + `<PartNumberMarker>${marker}</PartNumberMarker><IsTruncated>${next !== undefined}</IsTruncated>`
    + `${cursor}${parts}</ListPartsResult>`;
}

test('programmatic completion signs each ListParts page and accepts the exact final receipt', async (t) => {
  const first = Array.from({ length: 12 }, (_, index) => index + 1);
  const pages = [[0, first, 12], [12, [13]]];
  let index = 0;
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    assert.ok(index < pages.length);
    const args = pages[index++];
    const encoded = await verifySignedRequest(request, 'GET', `max-parts=12&part-number-marker=${args[0]}&${uploadQuery}`, {});
    assert.equal(encoded.length, 0);
    return new Response(listedParts(...args));
  });
  assert.equal(await confirmProgrammaticParts(false), 13);
  assert.equal(fetch.mock.callCount(), 2);
  await assert.rejects(confirmProgrammaticParts(true), rejectedWith('InvalidRequest'));
  assert.equal(fetch.mock.callCount(), 2);
});

for (const [name, status, page, error] of [
  ['missing parts on the final page', 200, listedParts(0, [1]), 'Unconfirmed(Some(PartReceipt))'],
  ['a divergent cursor', 200, listedParts(0, [1], 2), 'Unconfirmed(Some(PartReceipt))'],
  ['provider failure', 503, '', 'Unconfirmed(None)'],
]) {
  test(`programmatic completion stops after ${name}`, async (t) => {
    const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
      await verifySignedRequest(request, 'GET', `max-parts=12&part-number-marker=0&${uploadQuery}`, {});
      return new Response(page, { status });
    });
    await assert.rejects(confirmProgrammaticParts(false), rejectedWith(error));
    assert.equal(fetch.mock.callCount(), 1);
  });
}

for (const [name, second] of [
  ['extra parts', listedParts(12, [13, 14])],
  ['truncation past the declared final part', listedParts(12, [13], 13)],
]) {
  test(`programmatic completion rejects ${name}`, async (t) => {
    const first = Array.from({ length: 12 }, (_, index) => index + 1);
    const pages = [[0, listedParts(0, first, 12)], [12, second]];
    let index = 0;
    const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
      assert.ok(index < pages.length);
      const [marker, page] = pages[index++];
      await verifySignedRequest(request, 'GET', `max-parts=12&part-number-marker=${marker}&${uploadQuery}`, {});
      return new Response(page);
    });
    await assert.rejects(confirmProgrammaticParts(false), rejectedWith('Unconfirmed(Some(PartReceipt))'));
    assert.equal(fetch.mock.callCount(), 2);
  });
}

test('programmatic recovery validates preflight before a signed checksum HEAD', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', () => assert.fail('request before preflight'));
  for (const mode of ['wrong-bucket', 'wrong-provider', 'wrong-count']) {
    await assert.rejects(recoverProgrammaticAtProvider(mode), rejectedWith('InvalidRequest'));
  }
  assert.equal(fetch.mock.callCount(), 0);
});

for (const mode of ['matching', 'wrong-order', 'expired']) {
  test(`programmatic recovery handles a ${mode} checksum HEAD`, async (t) => {
    if (mode === 'expired') t.mock.timers.enable({ apis: ['Date'], now: Date.now() });
    const digests = (mode === 'wrong-order' ? [2, 1] : [1, 2]).map(n => Buffer.alloc(32, n));
    const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
      const body = await verifySignedRequest(request, 'HEAD', '', { 'x-amz-checksum-mode': 'ENABLED' });
      assert.equal(body.length, 0);
      if (mode === 'expired') t.mock.timers.tick(1100);
      return new Response(null, { headers: {
        'content-length': String(5_244_160 + 65),
        'x-amz-checksum-type': 'COMPOSITE',
        'x-amz-checksum-sha256': `${checksum(Buffer.concat(digests))}-2`,
        'x-amz-version-id': version,
        [completionMarker]: initiationHeaders[completionMarker],
      } });
    });
    if (mode === 'matching') assert.equal(await recoverProgrammaticAtProvider(mode), version);
    else await assert.rejects(recoverProgrammaticAtProvider(mode), rejectedWith(transportFailure));
    assert.equal(fetch.mock.callCount(), 1);
  });
}

test('programmatic readback refuses foreign context, bucket or ETag before fetching', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', () => assert.fail('request before custody checks'));
  for (const mode of ['context', 'bucket', 'etag']) {
    await assert.rejects(enrollProgrammatic(mode, () => {}), rejectedWith('Body(Inventory)'));
  }
  assert.equal(fetch.mock.callCount(), 0);
});

for (const observed of [version, 'another-version']) {
  test(`programmatic readback checks the signed GET version against ${observed}`, async (t) => {
    let wire;
    const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
      const body = await verifySignedRequest(request, 'GET', versionQuery, {});
      assert.equal(body.length, 0);
      return new Response(wire, { headers: {
        'content-length': String(wire.length), 'x-amz-version-id': observed,
      } });
    });
    const pending = enrollProgrammatic('matching', bytes => { wire = Buffer.from(bytes); });
    if (observed === version) assert.equal(await pending, 1);
    else await assert.rejects(pending, rejectedWith('Body(Response)'));
    assert.equal(fetch.mock.callCount(), 1);
  });
}

for (const key of [mediaKey, sidecarKey]) {
  test(`retirement signs DELETE and HEAD against the same exact version of ${key.split('/')[0]}`, async (t) => {
    const methods = [];
    const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
      methods.push(request.method);
      const body = await verifySignedRequest(request, request.method, versionQuery, {}, key, retirementBucket);
      assert.equal(body.length, 0);
      return new Response(null, { status: request.method === 'DELETE' ? 204 : 404 });
    });
    await retire(retirementBucket, key, version);
    assert.deepEqual(methods, ['DELETE', 'HEAD']);
    assert.equal(fetch.mock.callCount(), 2);
  });
}

test('retirement refuses a foreign bucket, unexpected key or absent version before fetch', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', () => assert.fail('unexpected fetch'));
  for (const args of [[bucket, mediaKey, version], [retirementBucket, `${mediaKey}/../other`, version],
    [retirementBucket, sidecarKey.replace(/00000000$/, '00000001'), version], [retirementBucket, mediaKey, 'null']]) {
    await assert.rejects(retire(...args), rejectedWith('Refused'));
  }
  assert.equal(fetch.mock.callCount(), 0);
});

test('retirement refuses to confirm when the exact version still answers HEAD', async (t) => {
  t.mock.method(globalThis, 'fetch', async (request) => {
    await verifySignedRequest(request, request.method, versionQuery, {}, mediaKey, retirementBucket);
    return new Response(null, { status: request.method === 'DELETE' ? 204 : 200 });
  });
  await assert.rejects(retire(retirementBucket, mediaKey, version), rejectedWith('Unconfirmed'));
});

test('signs the exact multipart POST once and collects its version and body', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    const body = await verifySignedRequest(request, 'POST', uploadQuery);
    return new Response(completionReceipt(body.toString()), { headers: { 'x-amz-version-id': version } });
  });
  assert.equal(await complete('success'), version);
  assert.equal(fetch.mock.callCount(), 1);
});

for (const [scenario, overriddenHeaders, failure] of [
  ['matching HEAD', {}, null],
  ['stalled response body', {}, null],
  ['completion still in flight', {}, transportFailure],
  ['foreign initiation', { [completionMarker]: 'different-attempt' }, transportFailure],
  ['different checksum', { 'x-amz-checksum-sha256': 'different-checksum' }, transportFailure],
  ['wrong length', { 'content-length': String(ciphertextLength + 1) }, transportFailure],
  ['null version', { 'x-amz-version-id': 'null' }, 'Unconfirmed(Some(CompletionVersion))'],
]) {
  test(`recovers a lost completion response with ${scenario}`, async (t) => {
    const stillCommitting = scenario === 'completion still in flight';
    const stalled = stillCommitting || scenario === 'stalled response body';
    const operations = [];
    let marker;
    let partChecksum;
    let committed;
    let stalledSignal;
    let recoveryResponse;
    t.mock.method(globalThis, 'fetch', async (request) => {
      const query = new URL(request.url).search.slice(1);
      operations.push(`${request.method} ${query}`);
      if (request.method === 'POST' && query === 'uploads=') {
        await verifySignedRequest(request, 'POST', 'uploads=', initiationHeaders);
        marker = request.headers.get(completionMarker);
        return new Response(initiationReceipt());
      }
      if (request.method === 'PUT') {
        const body = await verifySignedRequest(request, 'PUT', `partNumber=1&${initiatedQuery}`);
        partChecksum = checksum(body);
        return new Response(null, {
          headers: { etag: '"fixture-part"', 'x-amz-checksum-sha256': partChecksum },
        });
      }
      if (request.method === 'POST') {
        assert.equal(committed, undefined, 'completion was sent twice');
        const manifest = (await verifySignedRequest(request, 'POST', initiatedQuery)).toString();
        const receipt = completionReceipt(manifest, 'fixture-part');
        assert.ok(manifest.includes(`<ChecksumSHA256>${partChecksum}</ChecksumSHA256>`));
        if (!stillCommitting) {
          committed = {
            ...headHeaders,
            [completionMarker]: marker,
            'x-amz-checksum-type': 'COMPOSITE',
            'x-amz-checksum-sha256': /<ChecksumSHA256>([^<]+)/.exec(receipt)[1],
          };
        }
        if (stalled) {
          stalledSignal = request.signal;
          return new Response(new ReadableStream(), {
            headers: committed ? { 'x-amz-version-id': version } : {},
          });
        }
        throw new Error('completion response lost after storing the version');
      }
      if (query === '') {
        if (stalled) assert.equal(stalledSignal?.aborted, true);
        await verifySignedRequest(request, 'HEAD', '', { 'x-amz-checksum-mode': 'ENABLED' });
        recoveryResponse = stillCommitting
          ? new Response(null, { status: 404 })
          : new Response(null, { headers: { ...committed, ...overriddenHeaders } });
        return recoveryResponse;
      }
      await verifySignedRequest(request, 'HEAD', versionQuery, {});
      return new Response(null, { headers: committed });
    });
    const result = complete('init-completion-response-lost');
    if (failure) {
      await assert.rejects(result, rejectedWith(failure));
    } else {
      assert.equal(await result, version);
    }
    assert.equal(Boolean(committed), !stillCommitting);
    assert.equal(recoveryResponse?.status, stillCommitting ? 404 : 200);
    assert.deepEqual(operations, [
      'POST uploads=', `PUT partNumber=1&${initiatedQuery}`, `POST ${initiatedQuery}`, 'HEAD ',
      ...(failure ? [] : [`HEAD ${versionQuery}`]),
    ]);
  });
}

test('signs the ciphertext part and accepts only its matching checksum and ETag', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    const body = await verifySignedRequest(request, 'PUT', `partNumber=1&${uploadQuery}`);
    assert.equal(body.length, ciphertextLength);
    return new Response(null, { headers: { etag: '"fixture-part"', 'x-amz-checksum-sha256': checksum(body) } });
  });
  assert.equal(await complete('part'), '"fixture-part"');
  assert.equal(fetch.mock.callCount(), 1);
});

test('signs the sealer-derived sidecar page and captures its returned version', async (t) => {
  let sentPage;
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    sentPage = await verifySignedRequest(request, 'PUT', '', undefined, sidecarKey);
    return new Response(null, { headers: { 'x-amz-version-id': version } });
  });
  const receipt = JSON.parse(await complete('sidecar'));
  assert.equal(fetch.mock.callCount(), 1);
  assert.deepEqual(sentPage, Buffer.from(receipt.expectedPage, 'hex'));
  assert.equal(sentPage.length, 124);
  assert.equal(sentPage.subarray(0, 8).toString(), 'NNTDGP01');
  assert.equal(sentPage.subarray(12, 28).toString('hex'), mapId);
  assert.equal(sentPage.readUInt32BE(80), 0);
  assert.equal(receipt.version, version);
});

for (const existing of [false, true]) {
  test(`Kofra sidecar pins a ${existing ? 'pre-existing' : 'new'} content-addressed page`, async (t) => {
    const bucket = 'nntune-staging';
    const etag = '"page-etag"';
    let bytes;
    let address;
    const methods = [];
    t.mock.method(globalThis, 'fetch', async (request) => {
      methods.push(request.method);
      if (request.method === 'PUT') {
        const body = Buffer.from(await request.clone().arrayBuffer());
        address = sha256(body);
        bytes = await verifySignedRequest(request, 'PUT', '', { 'if-none-match': '*',
          'x-amz-checksum-sha256': checksum(body) }, `${sidecarKey}/${address}`, bucket);
        return new Response(null, { status: existing ? 412 : 200, headers: { etag } });
      }
      await verifySignedRequest(request, 'HEAD', '', { 'x-amz-checksum-mode': 'ENABLED' }, `${sidecarKey}/${address}`, bucket);
      return new Response(null, { headers: { etag, 'content-length': String(bytes.length) } });
    });
    const receipt = JSON.parse(await complete('sidecar-kofra'));
    assert.deepEqual(methods, existing ? ['PUT', 'HEAD'] : ['PUT']);
    assert.deepEqual(bytes, Buffer.from(receipt.expectedPage, 'hex'));
    assert.equal(receipt.version, `kofra:${address}:${etag}:`);
  });
}

test('refuses sidecar PUT for a different provider or bucket or an expired deadline', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', () => { throw new Error('unexpected fetch'); });
  for (const mode of ['sidecar-foreign', 'sidecar-bucket', 'sidecar-expired']) {
    await assert.rejects(complete(mode), rejectedWith('Transport'));
  }
  assert.equal(fetch.mock.callCount(), 0);
});

for (const [name, response, failure] of [
  ['HTTP 500', () => new Response(null, { status: 500, headers: { 'x-amz-version-id': version } }), 'Receipt(Response)'],
  ['non-empty body', () => new Response('unexpected', { headers: { 'x-amz-version-id': version } }), 'Receipt(Response)'],
  ['missing version', () => new Response(null), 'Receipt(Version)'],
  ['null version', () => new Response(null, { headers: { 'x-amz-version-id': 'null' } }), 'Receipt(Version)'],
  ['joined versions', () => new Response(null, { headers: { 'x-amz-version-id': `${version}, other` } }), 'Receipt(Version)'],
  ['redirect', () => new Response(null, { status: 307, headers: { location: 'https://other.test/' } }), 'Transport'],
]) {
  test(`refuses ${name} in a sidecar PUT reply without resending`, async (t) => {
    const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
      await verifySignedRequest(request, 'PUT', '', undefined, sidecarKey);
      return response();
    });
    await assert.rejects(complete('sidecar'), rejectedWith(failure));
    assert.equal(fetch.mock.callCount(), 1);
  });
}

test('uses the initialized upload ID, signed part receipt and completed version through HEAD', async (t) => {
  const requests = [];
  let uploadedChecksum;
  t.mock.method(globalThis, 'fetch', async (request) => {
    const query = new URL(request.url).search.slice(1);
    requests.push(`${request.method} ${query}`);
    if (query === 'uploads=') {
      const body = await verifySignedRequest(request, 'POST', 'uploads=', initiationHeaders);
      assert.equal(body.length, 0);
      return new Response(initiationReceipt());
    }
    if (request.method === 'PUT') {
      const body = await verifySignedRequest(request, 'PUT', `partNumber=1&${initiatedQuery}`);
      assert.equal(body.length, ciphertextLength);
      uploadedChecksum = checksum(body);
      return new Response(null, { headers: { etag: '"fixture-part"', 'x-amz-checksum-sha256': uploadedChecksum } });
    }
    if (request.method === 'HEAD') {
      assert.equal(request.body, null);
      const body = await verifySignedRequest(request, 'HEAD', versionQuery, {});
      assert.equal(body.length, 0);
      return new Response(null, { headers: headHeaders });
    }
    const manifest = (await verifySignedRequest(request, 'POST', initiatedQuery)).toString();
    assert.ok(manifest.includes(`<ChecksumSHA256>${uploadedChecksum}</ChecksumSHA256>`));
    return new Response(completionReceipt(manifest, 'fixture-part'), { headers: { 'x-amz-version-id': version } });
  });
  assert.equal(await complete('init-upload-completion-head'), version);
  assert.deepEqual(requests, [
    'POST uploads=', `PUT partNumber=1&${initiatedQuery}`, `POST ${initiatedQuery}`, `HEAD ${versionQuery}`,
  ]);
});

function multipartManifest(parts) {
  const entries = [...parts].map(([number, receipt]) =>
    `<Part><PartNumber>${number}</PartNumber><ETag>&quot;${receipt.etag.slice(1, -1)}&quot;</ETag>`
    + `<ChecksumSHA256>${receipt['x-amz-checksum-sha256']}</ChecksumSHA256></Part>`);
  return '<CompleteMultipartUpload xmlns="http://s3.amazonaws.com/doc/2006-03-01/">'
    + entries.join('') + '</CompleteMultipartUpload>';
}

function multipartCompletionReceipt(parts) {
  const composite = checksum(Buffer.concat([...parts.values()].map(
    (receipt) => Buffer.from(receipt['x-amz-checksum-sha256'], 'base64'))));
  return new Response(
    `<CompleteMultipartUploadResult><Bucket>${bucket}</Bucket><Key>${mediaKey}</Key>`
    + `<ChecksumSHA256>${composite}-${parts.size}</ChecksumSHA256></CompleteMultipartUploadResult>`,
    { headers: { 'x-amz-version-id': version } },
  );
}

const partBytes = 5_244_160;
const plainChunkBytes = 65_536;

async function exerciseMultipartResume(t, mode, run = () => complete(mode)) {
  const tailBytes = wireHeaderLength + Math.ceil(partBytes / plainChunkBytes) * 16;
  const requests = [];
  const stored = new Map();
  const lateFailure = mode === 'multipart-resume-timeout' ? Promise.withResolvers() : null;
  let interrupted;
  let firstSignal;
  let lateStatus;
  t.mock.method(globalThis, 'fetch', async (request) => {
    const url = new URL(request.url);
    const query = url.search.slice(1);
    requests.push(`${request.method} ${query}`);
    if (request.method === 'PUT') {
      const number = Number(url.searchParams.get('partNumber'));
      assert.ok(number === 1 || number === 2);
      const body = await verifySignedRequest(request, 'PUT', `partNumber=${number}&${uploadQuery}`);
      assert.equal(body.length, number === 1 ? partBytes : tailBytes);
      const receipt = { etag: `"fixture-part-${number}"`, 'x-amz-checksum-sha256': checksum(body) };
      if (number === 2 && !interrupted) {
        assert.deepEqual([...stored.keys()], [1]);
        interrupted = body;
        if (lateFailure) {
          firstSignal = request.signal;
          stored.set(number, receipt);
          // Keep the provider reply pending even after the caller aborts.
          await lateFailure.promise;
          const response = new Response(null, { status: 503 });
          lateStatus = response.status;
          return response;
        }
        throw new Error('synthetic interruption before storing part 2');
      }
      if (number === 2) {
        assert.deepEqual(body, interrupted);
        if (lateFailure) {
          assert.equal(firstSignal.aborted, true);
          assert.deepEqual(stored.get(number), receipt);
          // The sender drops the retry controller when it has consumed the reply.
          request.signal.addEventListener('abort', () => queueMicrotask(lateFailure.resolve), { once: true });
          return new Response(null, { headers: stored.get(number) });
        }
      }
      assert.equal(stored.has(number), false, 'a confirmed part must never be overwritten');
      stored.set(number, receipt);
      return new Response(null, { headers: receipt });
    }
    if (lateFailure) {
      assert.equal(lateStatus, 503, 'the first request must fail before completion is sent');
    }
    const manifest = (await verifySignedRequest(request, 'POST', uploadQuery)).toString();
    assert.deepEqual([...stored.keys()], [1, 2]);
    assert.equal(manifest, multipartManifest(stored));
    return multipartCompletionReceipt(stored);
  });
  try {
    assert.equal(await run({ requests, stored }), version);
  } finally {
    lateFailure?.resolve();
  }
  assert.deepEqual(requests, [
    `PUT partNumber=1&${uploadQuery}`, `PUT partNumber=2&${uploadQuery}`,
    `PUT partNumber=2&${uploadQuery}`, `POST ${uploadQuery}`,
  ]);
}

test('resumes multipart upload with only the missing part and preserves the confirmed receipt',
  (t) => exerciseMultipartResume(t, 'multipart-resume'));

test('preserves the multipart retry receipt when the timed-out part request later fails',
  (t) => exerciseMultipartResume(t, 'multipart-resume-timeout'));

async function multipartFlac(contentMarker) {
  const source = await readFile(join(__dirname, '../../../../fixtures/synthetic-flac/admin-upload/fixture-1.flac'));
  const streamInfoEnd = 42;
  // The APPLICATION block differs within the first plaintext chunk, which is already confirmed.
  const application = Buffer.from([0x02, 0, 0, 5, ...Buffer.from('nntu'), contentMarker]);
  const paddingStart = streamInfoEnd + application.length;
  const bytes = Buffer.alloc(partBytes);
  source.copy(bytes, 0, 0, streamInfoEnd);
  bytes[4] &= 0x7f;
  application.copy(bytes, streamInfoEnd);
  // Insert a last PADDING block before the original audio frames.
  bytes.writeUInt32BE(0x81000000 + bytes.length - source.length - application.length - 4, paddingStart);
  source.copy(bytes, bytes.length - (source.length - streamInfoEnd), streamInfoEnd);
  return new File([bytes], 'track.flac', { type: 'audio/flac', lastModified: 0 });
}

test('keeps the same pending multipart attempt when a different FLAC is reselected', async (t) => {
  const original = await multipartFlac(1);
  const replacement = await multipartFlac(2);
  assert.equal(replacement.name, original.name);
  assert.equal(replacement.size, original.size);
  assert.equal(replacement.lastModified, original.lastModified);
  const bytes = new Uint8Array(await original.arrayBuffer());
  const differentBytes = new Uint8Array(await replacement.arrayBuffer());
  assert.notEqual(sha256(differentBytes), sha256(bytes));
  // A check limited to the missing part would see identical bytes.
  assert.equal(Buffer.compare(differentBytes.subarray(plainChunkBytes), bytes.subarray(plainChunkBytes)), 0);

  const selections = [];
  let confirmed;
  await exerciseMultipartResume(t, 'multipart-resume', ({ requests, stored }) =>
    resumeAfterSelection(bytes, async (offer, mismatch) => {
      assert.deepEqual(JSON.parse(offer), {
        session: 'fixture-session', bucket, key: mediaKey,
        uploadId: new URLSearchParams(uploadQuery).get('uploadId'),
        size: original.size, contentSha256: sha256(bytes), confirmedParts: 1,
      });
      assert.deepEqual(requests, [
        `PUT partNumber=1&${uploadQuery}`, `PUT partNumber=2&${uploadQuery}`,
      ]);
      assert.deepEqual([...stored.keys()], [1]);
      if (mismatch) assert.equal(stored.get(1), confirmed);
      else confirmed = stored.get(1);
      selections.push(mismatch);
      assert.ok(selections.length <= 2);
      return mismatch ? new Uint8Array(await original.arrayBuffer()) : differentBytes;
    }));
  assert.deepEqual(selections, [false, true]);
});

test('preserves confirmed progress when a pre-finalization multipart status reply arrives late', { timeout: 10_000 }, async (t) => {
  const requests = [];
  const stored = new Map();
  const observations = [];
  const statusReply = Promise.withResolvers();
  const expectedPuts = [`PUT partNumber=1&${uploadQuery}`, `PUT partNumber=2&${uploadQuery}`];
  t.mock.method(globalThis, 'fetch', async (request) => {
    const url = new URL(request.url);
    requests.push(`${request.method} ${url.search.slice(1)}`);
    if (request.method === 'PUT') {
      const number = Number(url.searchParams.get('partNumber'));
      assert.equal(stored.has(number), false, 'a confirmed part must never be sent again');
      assert.equal(number, stored.size + 1);
      const body = await verifySignedRequest(request, 'PUT', `partNumber=${number}&${uploadQuery}`);
      const receipt = { etag: `"fixture-part-${number}"`, 'x-amz-checksum-sha256': checksum(body) };
      stored.set(number, receipt);
      return new Response(null, { headers: receipt });
    }
    const manifest = (await verifySignedRequest(request, 'POST', uploadQuery)).toString();
    assert.deepEqual([...stored.keys()], [1, 2]);
    assert.equal(manifest, multipartManifest(stored));
    return multipartCompletionReceipt(stored);
  });

  assert.equal(await completeWithDelayedStatus((stage, count) => {
    observations.push([stage, count]);
    if (stage === 'status') {
      assert.deepEqual(requests, expectedPuts.slice(0, 1));
      return statusReply.promise;
    }
    assert.deepEqual(requests, expectedPuts);
    if (stage === 'confirmed') {
      assert.equal(count, 2);
      statusReply.resolve();
    }
  }), version);
  assert.deepEqual(observations, [['status', 1], ['confirmed', 2], ['resumed', 2]]);
  assert.deepEqual(requests, [...expectedPuts, `POST ${uploadQuery}`]);
});

test('rejects a conflicting pre-finalization multipart status reply', { timeout: 10_000 }, async (t) => {
  const requests = [];
  const stored = new Map();
  const statusReply = Promise.withResolvers();
  t.mock.method(globalThis, 'fetch', async (request) => {
    const url = new URL(request.url);
    requests.push(`${request.method} ${url.search.slice(1)}`);
    if (request.method === 'PUT') {
      const number = Number(url.searchParams.get('partNumber'));
      const body = await verifySignedRequest(request, 'PUT', `partNumber=${number}&${uploadQuery}`);
      const receipt = { etag: `"fixture-part-${number}"`, 'x-amz-checksum-sha256': checksum(body) };
      stored.set(number, receipt);
      return new Response(null, { headers: receipt });
    }
    assert.fail('conflicting status must be rejected before completion');
  });
  await assert.rejects(
    completeWithConflictingStatus((stage, count) => {
      if (stage === 'status') {
        assert.equal(count, 1);
        assert.deepEqual(requests, [`PUT partNumber=1&${uploadQuery}`]);
        return statusReply.promise;
      }
      assert.equal(stage, 'confirmed');
      assert.equal(count, 2);
      statusReply.resolve();
    }),
    rejectedWith('conflicting multipart status'),
  );
  assert.deepEqual(requests, [
    `PUT partNumber=1&${uploadQuery}`, `PUT partNumber=2&${uploadQuery}`,
  ]);
});

function mockMultipartAckResume(t) {
  const partBytes = 5_244_160;
  const tailBytes = wireHeaderLength + Math.ceil(partBytes / 65_536) * 16;
  const requests = [];
  const stored = new Map();
  let interrupted;
  t.mock.method(globalThis, 'fetch', async (request) => {
    const url = new URL(request.url);
    const query = url.search.slice(1);
    requests.push(`${request.method} ${query}`);
    if (request.method === 'PUT') {
      const number = Number(url.searchParams.get('partNumber'));
      assert.ok(number === 1 || number === 2);
      const body = await verifySignedRequest(request, 'PUT', `partNumber=${number}&${uploadQuery}`);
      assert.equal(body.length, number === 1 ? partBytes : tailBytes);
      if (number === 2 && !interrupted) {
        assert.deepEqual([...stored.keys()], [1]);
        interrupted = body;
        throw new Error('synthetic interruption before storing part 2');
      }
      if (number === 2) assert.deepEqual(body, interrupted);
      const receipt = { etag: `"fixture-part-${number}"`, 'x-amz-checksum-sha256': checksum(body) };
      stored.set(number, receipt);
      return new Response(null, { headers: receipt });
    }
    const manifest = (await verifySignedRequest(request, 'POST', uploadQuery)).toString();
    assert.deepEqual([...stored.keys()], [1, 2]);
    assert.equal(manifest, multipartManifest(stored));
    return multipartCompletionReceipt(stored);
  });
  return { requests, stored };
}

const resumedPuts = [
  `PUT partNumber=1&${uploadQuery}`, `PUT partNumber=2&${uploadQuery}`,
  `PUT partNumber=2&${uploadQuery}`,
];

for (const recover of [false, true]) {
  test(recover ? 'reconciles the pending part after a correctly bound acknowledgement'
    : 'keeps the part pending after a wrong-part acknowledgement for the same upload', async (t) => {
    const { requests, stored } = mockMultipartAckResume(t);
    const uploadId = new URLSearchParams(uploadQuery).get('uploadId');
    let reads = 0;
    const readPartAck = (targetBucket, key, id, number) => {
      assert.deepEqual([targetBucket, key, id, number], [bucket, mediaKey, uploadId, 2]);
      assert.deepEqual(requests, resumedPuts, 'readback must precede completion');
      const receipt = stored.get(number);
      reads += 1;
      return {
        uploadId,
        partNumber: recover && reads === 2 ? number : 3,
        etag: receipt.etag,
        checksum: receipt['x-amz-checksum-sha256'],
      };
    };
    if (recover) {
      assert.equal(await complete('multipart-resume-ack', readPartAck), version);
      assert.deepEqual(requests, [...resumedPuts, `POST ${uploadQuery}`]);
    } else {
      await assert.rejects(
        complete('multipart-resume-ack', readPartAck),
        rejectedWith('unconfirmed part acknowledgement'),
      );
      assert.deepEqual(requests, resumedPuts);
    }
    assert.equal(reads, 2);
  });
}

for (const [name, error] of [
  ['completes a matching full multipart inventory', null],
  ['keeps completion pending when the provider refuses part 2', 'CompletionStatus'],
  ['keeps completion pending when the returned composite disagrees with part 2', 'Checksum'],
]) {
  test(name, async (t) => {
    const requests = [];
    const confirmed = new Map();
    const stored = new Map();
    let secondPart;
    t.mock.method(globalThis, 'fetch', async (request) => {
      const url = new URL(request.url);
      requests.push(`${request.method} ${url.search.slice(1)}`);
      if (request.method === 'PUT') {
        const number = confirmed.size + 1;
        assert.ok(number <= 2);
        const body = await verifySignedRequest(request, 'PUT', `partNumber=${number}&${uploadQuery}`);
        const receipt = { etag: `"fixture-part-${number}"`, 'x-amz-checksum-sha256': checksum(body) };
        confirmed.set(number, receipt);
        stored.set(number, receipt);
        if (number === 2) {
          secondPart = body;
        }
        return new Response(null, { headers: receipt });
      }

      const manifest = (await verifySignedRequest(request, 'POST', uploadQuery)).toString();
      assert.deepEqual([...confirmed.keys()], [1, 2]);
      assert.equal(manifest, multipartManifest(confirmed));
      if (error) {
        // Replace part 2 after confirmation with different bytes of the same length.
        secondPart[0] ^= 1;
        stored.set(2, { etag: '"replacement-part-2"', 'x-amz-checksum-sha256': checksum(secondPart) });
      }
      assert.deepEqual([...stored.keys()], [1, 2]);
      assert.deepEqual(stored.get(1), confirmed.get(1));
      if (error) {
        assert.notEqual(stored.get(2).etag, confirmed.get(2).etag);
        assert.notEqual(stored.get(2)['x-amz-checksum-sha256'], confirmed.get(2)['x-amz-checksum-sha256']);
        if (error === 'CompletionStatus') {
          return new Response('<Error><Code>InvalidPart</Code></Error>', { status: 400 });
        }
      } else {
        assert.equal(manifest, multipartManifest(stored));
      }
      return multipartCompletionReceipt(stored);
    });

    if (error) {
      await assert.rejects(complete('multipart-resume-full'), rejectedWith(`Unconfirmed(Some(${error}))`));
    } else {
      assert.equal(await complete('multipart-resume-full'), version);
    }
    assert.deepEqual(requests, [
      `PUT partNumber=1&${uploadQuery}`, `PUT partNumber=2&${uploadQuery}`, `POST ${uploadQuery}`,
    ]);
  });
}

for (const [name, loseAck, changedDigest] of [
  ['publishes one multipart version when the final part acknowledgement arrives', false, false],
  ['publishes one multipart version when the final part acknowledgement is lost', true, false],
  ['keeps multipart completion pending when the unacknowledged part has a different digest', true, true],
]) {
  test(name, async (t) => {
    const stored = new Map();
    const requests = [];
    let published;
    let finalBody;
    t.mock.method(globalThis, 'fetch', async (request) => {
      const url = new URL(request.url);
      requests.push(`${request.method} ${url.search.slice(1)}`);
      if (request.method === 'PUT') {
        const number = Number(url.searchParams.get('partNumber'));
        assert.equal(number, stored.size + 1, 'a stored part must never be sent again');
        assert.ok(number <= 2);
        const body = await verifySignedRequest(request, 'PUT', `partNumber=${number}&${uploadQuery}`);
        const receipt = { etag: `"fixture-part-${number}"`, 'x-amz-checksum-sha256': checksum(body) };
        stored.set(number, { receipt, len: body.length });
        if (number === 2 && loseAck) {
          finalBody = body;
          throw new Error('synthetic final part acknowledgement lost after storing ciphertext');
        }
        return new Response(null, { headers: receipt });
      }
      const manifest = (await verifySignedRequest(request, 'POST', uploadQuery)).toString();
      assert.deepEqual([...stored.keys()], [1, 2]);
      assert.equal(published, undefined, 'the upload can publish only once');
      const receipts = new Map([...stored].map(([number, part]) => [number, part.receipt]));
      assert.equal(manifest, multipartManifest(receipts));
      published = version;
      return multipartCompletionReceipt(receipts);
    });

    const readPage = (listedBucket, key, uploadId, marker) => {
      assert.deepEqual([listedBucket, key, uploadId, marker], [
        bucket, mediaKey, new URLSearchParams(uploadQuery).get('uploadId'), null,
      ]);
      assert.deepEqual([...stored.keys()], [1, 2]);
      assert.equal(published, undefined);
      requests.push('LIST parts');
      if (changedDigest) {
        // A separate write replaces the stored part with bytes matching its own checksum.
        const replacement = Buffer.from(finalBody);
        replacement[0] ^= 1;
        const digest = checksum(replacement);
        assert.notEqual(digest, stored.get(2).receipt['x-amz-checksum-sha256']);
        stored.set(2, {
          receipt: { etag: '"replacement-part-2"', 'x-amz-checksum-sha256': digest },
          len: replacement.length,
        });
      }
      return { next_marker: null, parts: [...stored].map(([number, { receipt, len }]) => ({
        number, len, etag: receipt.etag, digest: [...Buffer.from(receipt['x-amz-checksum-sha256'], 'base64')],
      })) };
    };

    const result = complete(loseAck ? 'multipart-resume-lost-ack' : 'multipart-resume-full', loseAck ? readPage : undefined);
    if (changedDigest) {
      await assert.rejects(result, rejectedWith('unconfirmed final part inventory'));
    } else {
      assert.equal(await result, version);
    }
    assert.equal(published, changedDigest ? undefined : version);
    assert.deepEqual(requests, [
      `PUT partNumber=1&${uploadQuery}`, `PUT partNumber=2&${uploadQuery}`,
      ...(loseAck ? ['LIST parts'] : []), ...(changedDigest ? [] : [`POST ${uploadQuery}`]),
    ]);
  });
}

const readbackPageVersion = 'page+%2F/=';
const readbackPageQuery = 'versionId=page%2B%252F%2F%3D';
const readbackHeaders = (bytes, id) => ({
  'content-length': String(bytes.length), 'x-amz-version-id': id,
});

function mockReadback(t, { mediaReply, pageReply, waitForPage = false } = {}) {
  let media;
  let page;
  let releaseCiphertext;
  const gets = [];
  t.mock.method(globalThis, 'fetch', async (request) => {
    const url = new URL(request.url);
    if (url.search === '?uploads=') {
      await verifySignedRequest(request, 'POST', 'uploads=', initiationHeaders);
      return new Response(initiationReceipt());
    }
    if (request.method === 'PUT' && url.search) {
      media = await verifySignedRequest(request, 'PUT', `partNumber=1&${initiatedQuery}`);
      return new Response(null, { headers: { etag: '"fixture-part"', 'x-amz-checksum-sha256': checksum(media) } });
    }
    if (request.method === 'POST') {
      const manifest = (await verifySignedRequest(request, 'POST', initiatedQuery)).toString();
      return new Response(completionReceipt(manifest, 'fixture-part'), { headers: { 'x-amz-version-id': version } });
    }
    if (request.method === 'HEAD') {
      await verifySignedRequest(request, 'HEAD', versionQuery, {});
      return new Response(null, { headers: readbackHeaders(media, version) });
    }
    if (request.method === 'PUT') {
      page = await verifySignedRequest(request, 'PUT', '', undefined, sidecarKey);
      return new Response(null, { headers: { 'x-amz-version-id': readbackPageVersion } });
    }
    assert.equal(request.body, null);
    assert.equal(request.headers.has('range'), false);
    if (url.pathname === `/${bucket}/${mediaKey}`) {
      await verifySignedRequest(request, 'GET', versionQuery, {});
      gets.push(mediaKey);
      const headers = readbackHeaders(media, version);
      if (mediaReply) return mediaReply(media, headers, request);
      const body = new ReadableStream({
        start(controller) {
          controller.enqueue(new Uint8Array());
          controller.enqueue(media.subarray(0, 7));
          controller.enqueue(media.subarray(7, wireHeaderLength));
          const finish = () => {
            controller.enqueue(media.subarray(wireHeaderLength));
            controller.close();
          };
          if (waitForPage) releaseCiphertext = finish;
          else finish();
        },
      });
      return new Response(body, { headers });
    }
    await verifySignedRequest(request, 'GET', readbackPageQuery, {}, sidecarKey);
    gets.push(sidecarKey);
    releaseCiphertext?.();
    const headers = readbackHeaders(page, readbackPageVersion);
    return pageReply ? pageReply(page, headers) : new Response(page, { headers });
  });
  return gets;
}

test('streams the completed media and sidecar versions into authenticated readback', async (t) => {
  // Only the wire header is available until the verifier opens the sidecar.
  const gets = mockReadback(t, { waitForPage: true });
  assert.equal(await complete('readback'), version);
  assert.deepEqual(gets, [mediaKey, sidecarKey]);
});

for (const [name, mediaReply, failure] of [
  ['HTTP 206', (bytes, headers) => new Response(bytes, { status: 206, headers }), 'Response'],
  ['wrong version', (bytes, headers) => new Response(bytes, {
    headers: { ...headers, 'x-amz-version-id': 'other' },
  }), 'Response'],
  ['missing version', (bytes, headers) => new Response(bytes, {
    headers: { 'content-length': headers['content-length'] },
  }), 'Response'],
  ['joined versions', (bytes, headers) => new Response(bytes, {
    headers: { ...headers, 'x-amz-version-id': `${version}, other` },
  }), 'Transport'],
  ['wrong length', (bytes, headers) => new Response(bytes, {
    headers: { ...headers, 'content-length': String(bytes.length + 1) },
  }), 'Response'],
  ['joined lengths', (bytes, headers) => new Response(bytes, {
    headers: { ...headers, 'content-length': `${bytes.length}, ${bytes.length}` },
  }), 'Transport'],
  ['content range', (bytes, headers) => new Response(bytes, {
    headers: { ...headers, 'content-range': `bytes 0-${bytes.length - 1}/${bytes.length}` },
  }), 'Response'],
  ['content encoding', (bytes, headers) => new Response(bytes, {
    headers: { ...headers, 'content-encoding': 'gzip' },
  }), 'Transport'],
  ['redirect', (_bytes, headers) => new Response(null, {
    status: 307, headers: { ...headers, location: 'https://other.test/' },
  }), 'Transport'],
]) {
  test(`refuses ${name} on the first readback GET`, async (t) => {
    const gets = mockReadback(t, { mediaReply });
    await assert.rejects(complete('readback'), rejectedWith(`Body(${failure})`));
    assert.deepEqual(gets, [mediaKey]);
  });
}

test('rejects a truncated sidecar and trailing media even with exact declared lengths', async (t) => {
  await t.test('truncated sidecar', async (t) => {
    const gets = mockReadback(t, {
      pageReply: (bytes, headers) => new Response(bytes.subarray(0, -1), { headers }),
    });
    await assert.rejects(complete('readback'), rejectedWith('Body(Truncated)'));
    assert.deepEqual(gets, [mediaKey, sidecarKey]);
  });
  await t.test('trailing media', async (t) => {
    const gets = mockReadback(t, {
      mediaReply: (bytes, headers) => new Response(Buffer.concat([bytes, Buffer.of(0)]), { headers }),
    });
    await assert.rejects(complete('readback'), rejectedWith('Body(Trailing)'));
    assert.deepEqual(gets, [mediaKey, sidecarKey]);
  });
});

test('rejects changed sidecar or ciphertext bytes with valid version and length headers', async (t) => {
  const changed = (bytes, headers) => {
    const body = Buffer.from(bytes);
    body[body.length - 1] ^= 1;
    return new Response(body, { headers });
  };
  await t.test('changed sidecar', async (t) => {
    const gets = mockReadback(t, { pageReply: changed });
    await assert.rejects(complete('readback'), rejectedWith('Body(Content(Frame(Page(HashMismatch))))'));
    assert.deepEqual(gets, [mediaKey, sidecarKey]);
  });
  await t.test('changed ciphertext', async (t) => {
    const gets = mockReadback(t, { mediaReply: changed });
    await assert.rejects(complete('readback'), rejectedWith('Body(Content(Frame(DigestMismatch)))'));
    assert.deepEqual(gets, [mediaKey, sidecarKey]);
  });
});

test('aborts readback when the media never reaches EOF', async (t) => {
  let signal;
  const gets = mockReadback(t, {
    mediaReply(bytes, headers, request) {
      signal = request.signal;
      const body = new ReadableStream({ start(controller) { controller.enqueue(bytes); } });
      return new Response(body, { headers });
    },
  });
  await assert.rejects(complete('readback-deadline'), rejectedWith('Body(Transport)'));
  assert.deepEqual(gets, [mediaKey, sidecarKey]);
  assert.equal(signal.aborted, true);
});

test('does not renew the deadline between GETs or chunk reads', async (t) => {
  // Each operation advances the clock by less than the 2 s fixture budget.
  // Date is mocked so the cumulative-deadline assertion is independent of host speed.
  await t.test('across GETs', async (t) => {
    t.mock.timers.enable({ apis: ['Date'], now: Date.now() });
    const delayed = (bytes, headers) => {
      t.mock.timers.tick(1100);
      return new Response(bytes, { headers });
    };
    const gets = mockReadback(t, { mediaReply: delayed, pageReply: delayed });
    await assert.rejects(complete('readback'), rejectedWith('Body(Transport)'));
    assert.deepEqual(gets, [mediaKey, sidecarKey]);
  });
  await t.test('across chunk reads', async (t) => {
    t.mock.timers.enable({ apis: ['Date'], now: Date.now() });
    let pulls = 0;
    const gets = mockReadback(t, {
      mediaReply(bytes, headers) {
        const body = new ReadableStream({
          pull(controller) {
            t.mock.timers.tick(1100);
            if (++pulls === 1) {
              controller.enqueue(bytes.subarray(0, 7));
            } else {
              controller.enqueue(bytes.subarray(7));
              controller.close();
            }
          },
        }, { highWaterMark: 0 });
        return new Response(body, { headers });
      },
    });
    await assert.rejects(complete('readback'), rejectedWith('Body(Transport)'));
    assert.equal(pulls, 2);
    assert.deepEqual(gets, [mediaKey]);
  });
});

test('refuses a foreign completion context before sending HEAD', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    const body = await verifySignedRequest(request, 'POST', uploadQuery);
    return new Response(completionReceipt(body.toString()), { headers: { 'x-amz-version-id': version } });
  });
  await assert.rejects(complete('head-context'), rejectedWith('InvalidRequest'));
  assert.equal(fetch.mock.callCount(), 1);
});

for (const [name, response, failure = 'InvalidResponse'] of [
  ['HTTP 500', () => new Response(null, { status: 500, headers: headHeaders })],
  ['non-empty body', () => new Response('unexpected', { headers: headHeaders })],
  ['content range', () => new Response(null, { headers: { ...headHeaders, 'content-range': 'bytes 0-64/65' } })],
  ['encoded response', () => new Response(null, { headers: { ...headHeaders, 'content-encoding': 'gzip' } }), 'Transport'],
  ['missing version', () => new Response(null, { headers: { 'content-length': headHeaders['content-length'] } }),
    'Receipt(MissingMetadata)'],
  ['wrong version', () => new Response(null, { headers: { ...headHeaders, 'x-amz-version-id': 'other' } }),
    'Receipt(WrongObject)'],
  ['null version', () => new Response(null, { headers: { ...headHeaders, 'x-amz-version-id': 'null' } })],
  ['joined versions', () => new Response(null, { headers: { ...headHeaders, 'x-amz-version-id': `${version}, other` } })],
  ['missing length', () => new Response(null, { headers: { 'x-amz-version-id': version } }), 'Receipt(MissingMetadata)'],
  ['wrong length', () => new Response(null, { headers: { ...headHeaders, 'content-length': String(ciphertextLength + 1) } }),
    'Receipt(SizeMismatch)'],
  ['signed length', () => new Response(null, { headers: { ...headHeaders, 'content-length': `+${ciphertextLength}` } })],
  ['joined lengths', () => new Response(null, {
    headers: { ...headHeaders, 'content-length': `${ciphertextLength}, ${ciphertextLength}` },
  })],
]) {
  test(`refuses ${name} in a HEAD reply without resending`, async (t) => {
    const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
      if (request.method === 'HEAD') {
        await verifySignedRequest(request, 'HEAD', versionQuery, {});
        return response();
      }
      const body = await verifySignedRequest(request, 'POST', uploadQuery);
      return new Response(completionReceipt(body.toString()), { headers: { 'x-amz-version-id': version } });
    });
    await assert.rejects(complete('head'), rejectedWith(failure));
    assert.equal(fetch.mock.callCount(), 2);
  });
}

test('refuses initiation with an unrelated provider or key before fetch', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', () => { throw new Error('unexpected fetch'); });
  await assert.rejects(complete('init-foreign'), rejectedWith(transportFailure));
  await assert.rejects(complete('init-other'), rejectedWith('InvalidRequest'));
  assert.equal(fetch.mock.callCount(), 0);
});

for (const [name, body, status = 200] of [
  ['HTTP 500', initiationReceipt(), 500],
  ['wrong bucket', initiationReceipt('other-bucket')],
  ['wrong key', initiationReceipt(bucket, 'media/other')],
  ['missing bucket', initiationReceipt().replace(`<Bucket>${bucket}</Bucket>`, '')],
  ['missing key', initiationReceipt().replace(`<Key>${mediaKey}</Key>`, '')],
  ['empty upload ID', initiationReceipt(bucket, mediaKey, '')],
  ['control character', initiationReceipt(bucket, mediaKey, 'upload&#10;id')],
  ['duplicate upload ID', initiationReceipt(bucket, mediaKey, 'one</UploadId><UploadId>two')],
  ['DOCTYPE', initiationReceipt().replace('?>', '?><!DOCTYPE InitiateMultipartUploadResult>')],
  ['embedded error', '<Error/>'],
]) {
  test(`refuses ${name} in an initiation reply without restarting the upload`, async (t) => {
    const fetch = t.mock.method(globalThis, 'fetch', async () => new Response(body, { status }));
    await assert.rejects(complete('init'), rejectedWith('Unconfirmed(Some(InitiationReceipt))'));
    assert.equal(fetch.mock.callCount(), 1);
  });
}

test('refuses an unrelated checkpoint, durable target, or provider before uploading the part', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', () => { throw new Error('unexpected fetch'); });
  for (const mode of ['part-other', 'part-context', 'part-durable-id', 'part-durable-session']) {
    await assert.rejects(complete(mode), rejectedWith('InvalidRequest'));
  }
  await assert.rejects(complete('part-foreign'), rejectedWith(transportFailure));
  assert.equal(fetch.mock.callCount(), 0);
});

for (const [name, response, error = 'PartReceipt'] of [
  ['HTTP 500', (headers) => new Response(null, { status: 500, headers })],
  ['non-empty success body', (headers) => new Response('unexpected', { headers })],
  ['missing checksum', () => new Response(null, { headers: { etag: '"fixture-part"' } })],
  ['wrong checksum', (headers) => new Response(null, { headers: { ...headers, 'x-amz-checksum-sha256': 'wrong' } }), 'Checksum'],
  ['missing ETag', ({ etag: _, ...headers }) => new Response(null, { headers })],
  ['joined ETags', (headers) => new Response(null, { headers: { ...headers, etag: '"first", "second"' } })],
]) {
  test(`rejects ${name} from UploadPart without resending`, async (t) => {
    const fetch = t.mock.method(globalThis, 'fetch', async (request) => response({
      etag: '"fixture-part"',
      'x-amz-checksum-sha256': checksum(Buffer.from(await request.arrayBuffer())),
    }));
    await assert.rejects(complete('part'), rejectedWith(`Unconfirmed(Some(${error}))`));
    assert.equal(fetch.mock.callCount(), 1);
  });
}

test('requires a canonical HTTPS origin before fetch', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', () => { throw new Error('unexpected fetch'); });
  for (const mode of ['http', 'path']) {
    await assert.rejects(complete(mode), rejectedWith('invalid configuration'));
  }
  assert.equal(fetch.mock.callCount(), 0);
});

test('refuses a foreign configuration or bucket or an expired deadline before fetch', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', () => { throw new Error('unexpected fetch'); });
  for (const mode of ['foreign', 'bucket', 'expired']) {
    await assert.rejects(complete(mode), rejectedWith(transportFailure));
  }
  assert.equal(fetch.mock.callCount(), 0);
});

for (const [name, response, failure = transportFailure] of [
  ['redirect', () => new Response(null, { status: 307, headers: { location: 'https://other.test/' } })],
  ['encoded response', () => new Response('fixture receipt', { headers: { 'content-encoding': 'gzip' } })],
  ['oversized response', () => new Response(new Uint8Array(16 * 1024 + 1))],
  ['receipt without a version', async (request) => new Response(completionReceipt(await request.text())),
    'Unconfirmed(Some(CompletionVersion))'],
  ['embedded error', () => new Response('<Error/>', { headers: { 'x-amz-version-id': version } }),
    'Unconfirmed(Some(EmbeddedError))'],
]) {
  test(`refuses ${name} after one fetch`, async (t) => {
    const fetch = t.mock.method(globalThis, 'fetch', async (request) => response(request));
    await assert.rejects(complete('success'), rejectedWith(failure));
    assert.equal(fetch.mock.callCount(), 1);
  });
}

test('the single deadline covers body reads and aborts the fetch', async (t) => {
  let signal;
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    signal = request.signal;
    return new Response(new ReadableStream());
  });
  await assert.rejects(complete('deadline'), rejectedWith(transportFailure));
  assert.equal(fetch.mock.callCount(), 1);
  assert.equal(signal.aborted, true);
});

const listQuery = `max-uploads=2&prefix=${encodeURIComponent(mediaKey)}&uploads=`;
const namespace = 'http://s3.amazonaws.com/doc/2006-03-01/';
const listedUpload = (key, id) => `<Upload><Key>${key}</Key><UploadId>${id}</UploadId>`
  + '<Initiator><ID>synthetic</ID></Initiator><Owner><ID>synthetic</ID></Owner>'
  + '<StorageClass>STANDARD</StorageClass><Initiated>2026-11-24T00:00:00Z</Initiated></Upload>';
const listing = (uploads, overrides = {}) => {
  const { name = bucket, prefix = mediaKey, truncated = 'false', ns = namespace } = overrides;
  return `<ListMultipartUploadsResult xmlns="${ns}"><Bucket>${name}</Bucket><Prefix>${prefix}</Prefix>`
    + `<KeyMarker/><UploadIdMarker/><MaxUploads>2</MaxUploads><IsTruncated>${truncated}</IsTruncated>`
    + `${uploads}</ListMultipartUploadsResult>`;
};

test('reconciles a sole exact upload and safely retries an interrupted abort', async (t) => {
  const suffix = `${mediaKey}-other`;
  const open = new Map([[mediaKey, initiatedId], [suffix, 'unrelated']]);
  const versions = new Map([[mediaKey, version]]);
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    if (request.method === 'GET') {
      assert.equal((await verifySignedRequest(request, 'GET', listQuery, {}, '')).length, 0);
      const completePage = listing([...open].map(([key, id]) => listedUpload(key, id)).join(''))
        .replace('<MaxUploads>', `<NextKeyMarker>${suffix}</NextKeyMarker>`
          + '<NextUploadIdMarker>unrelated</NextUploadIdMarker><MaxUploads>');
      return new Response(completePage);
    }
    assert.equal((await verifySignedRequest(request, 'DELETE', initiatedQuery, {})).length, 0);
    if (open.delete(mediaKey)) {
      throw new Error('synthetic loss of abort response');
    }
    return new Response('<Error><Code>NoSuchUpload</Code><Message>Already absent</Message></Error>',
      { status: 404 });
  });
  await assert.rejects(complete('reconcile'), rejectedWith('unconfirmed abort'));
  assert.equal(await complete('reconcile-replay'), initiatedId);
  assert.equal(fetch.mock.callCount(), 3);
  assert.deepEqual([...open], [[suffix, 'unrelated']]);
  assert.equal(versions.get(mediaKey), version);
});

test('accepts the empty 204 response to an exact signed abort', async (t) => {
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    await verifySignedRequest(request, 'DELETE', initiatedQuery, {});
    return new Response(null, { status: 204 });
  });
  assert.equal(await complete('reconcile-replay'), initiatedId);
  assert.equal(fetch.mock.callCount(), 1);
});

test('ambiguous or wrong-scope listings cannot reach abort', async (t) => {
  const exact = listedUpload(mediaKey, initiatedId);
  let reply;
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    await verifySignedRequest(request, 'GET', listQuery, {}, '');
    return new Response(reply);
  });
  for (const body of [
    listing(''),
    listing(listedUpload(`${mediaKey}-other`, 'unrelated')),
    listing(exact + exact),
    listing(exact + listedUpload('media/other', 'unrelated')),
    listing(exact, { truncated: 'true' }),
    listing(exact, { name: 'other-bucket' }),
    listing(exact, { prefix: 'media/other' }),
    listing(exact, { ns: 'https://other.test/' }),
    listing(exact + '<Error><Code>InternalError</Code></Error>'),
    listing(exact.replace('</Upload>', '<Error><Code>InternalError</Code></Error></Upload>')),
    listing(exact.replace('<UploadId>', '<UploadId>split</UploadId><UploadId>')),
    listing(exact.replace('<UploadId>', '<UploadId><Nested/>')),
    listing(exact.replace(initiatedId, 'x'.repeat(16 * 1024))),
    listing(exact) + '<Error><Code>NoSuchUpload</Code></Error>',
  ]) {
    reply = body;
    await assert.rejects(complete('reconcile'), rejectedWith('unconfirmed listing'));
  }
  assert.equal(fetch.mock.callCount(), 14);
  await assert.rejects(complete('reconcile-expired'), rejectedWith('unconfirmed listing'));
  assert.equal(fetch.mock.callCount(), 14);
});

test('an ambiguous or mismatched abort response stays unconfirmed', async (t) => {
  let reply;
  t.mock.method(globalThis, 'fetch', async (request) => {
    await verifySignedRequest(request, 'DELETE', initiatedQuery, {});
    return new Response(reply, { status: 404 });
  });
  for (const body of [
    '',
    '<Error><Code>NoSuchBucket</Code></Error>',
    '<Error><Code>NoSuchUpload</Code><Key>media/other</Key></Error>',
    '<Error><Code>NoSuchUpload</Code><UploadId>other</UploadId></Error>',
    '<Error><Code>NoSuchUpload</Code><Resource>/other-bucket/other-key</Resource></Error>',
    '<Error><Code>NoSuchUpload</Code><Code>NoSuchBucket</Code></Error>',
    '<Error><Code>NoSuchUpload</Code><Error><Code>InternalError</Code></Error></Error>',
  ]) {
    reply = body;
    await assert.rejects(complete('reconcile-replay'), rejectedWith('unconfirmed abort'));
  }
});

const inventoryUploadId = new URLSearchParams(uploadQuery).get('uploadId');
const terminalInventory = (parts) => ({ next_marker: null, parts });
const firstPartPage = ([first]) => ({ next_marker: 1, parts: [first] });
const completeInventoryPages = [
  [null, firstPartPage],
  [1, ([, second]) => terminalInventory([second])],
];
const repeatedMarkerPages = [
  [null, firstPartPage],
  [1, ([, second]) => ({ next_marker: 1, parts: [second] })],
];

function mockResumeInventory(t, laterPages) {
  const confirmed = [];
  const pages = [[null, () => terminalInventory([])], ...laterPages];
  let reads = 0;
  let completions = 0;
  const fetch = t.mock.method(globalThis, 'fetch', async (request) => {
    if (request.method === 'POST') {
      assert.equal(reads, pages.length, 'completion must wait for the coherent reread');
      const receipts = new Map(confirmed.map(({ number, etag, digest }) => [number, {
        etag, 'x-amz-checksum-sha256': Buffer.from(digest).toString('base64'),
      }]));
      const body = await verifySignedRequest(request, 'POST', uploadQuery);
      assert.equal(body.toString(), multipartManifest(receipts));
      completions += 1;
      return multipartCompletionReceipt(receipts);
    }
    const number = confirmed.length + 1;
    assert.ok(number <= 2, 'resume must preserve both confirmed uploads');
    const body = await verifySignedRequest(request, 'PUT', `partNumber=${number}&${uploadQuery}`);
    const etag = `"inventory-part-${number}"`;
    const sha = checksum(body);
    confirmed.push({ number, len: body.length, etag, digest: [...Buffer.from(sha, 'base64')] });
    return new Response(null, { headers: { etag, 'x-amz-checksum-sha256': sha } });
  });
  const readPage = (observedBucket, key, id, marker) => {
    assert.deepEqual([observedBucket, key, id], [bucket, mediaKey, inventoryUploadId]);
    assert.equal(confirmed.length, reads === 0 ? 0 : 2);
    assert.ok(reads < pages.length, 'unexpected inventory read');
    const [expectedMarker, reply] = pages[reads++];
    assert.equal(marker, expectedMarker);
    return reply(confirmed);
  };
  const verifyCalls = (expectedCompletions) => {
    assert.equal(reads, pages.length);
    assert.equal(completions, expectedCompletions);
    assert.equal(fetch.mock.callCount(), 2 + expectedCompletions);
  };
  return { confirmed, readPage, verifyCalls };
}

test('resumes from a complete two-page inventory on the first read', async (t) => {
  const { confirmed, readPage, verifyCalls } = mockResumeInventory(t, completeInventoryPages);
  const { statuses } = JSON.parse(await complete('multipart-resume', readPage));
  verifyCalls(1);
  assert.deepEqual(statuses, [
    { status: 'resumable', upload_id: inventoryUploadId, parts: [] },
    { status: 'resumable', upload_id: inventoryUploadId, parts: confirmed },
  ]);
});

for (const [kind, firstAttempt] of [
  ['a complete empty inventory', [[null, () => terminalInventory([])]]],
  ['a changed multipart part checksum', [
    [null, firstPartPage],
    [1, ([, second]) => terminalInventory([{
      ...second, digest: [second.digest[0] ^ 1, ...second.digest.slice(1)],
    }])],
  ]],
  ['identical multipart page overlap', [
    [null, firstPartPage],
    [1, ([first, second]) => terminalInventory([{ ...first }, second])],
  ]],
  ['conflicting multipart page overlap', [
    [null, firstPartPage],
    [1, ([first, second]) => terminalInventory([{ ...first, etag: '"overlapping-part-1"' }, second])],
  ]],
  ['a multipart part size mismatch', [
    [null, firstPartPage],
    [1, ([, second]) => terminalInventory([{ ...second, len: second.len + 1 }])],
  ]],
  ['a repeated continuation marker', repeatedMarkerPages],
  ['an inventory beyond the two-page limit', [
    [null, firstPartPage],
    [1, ([, second]) => ({ next_marker: 2, parts: [second] })],
  ]],
]) {
  test(`keeps the checkpoint across ${kind} and resumes on a coherent retry`, async (t) => {
    const { confirmed, readPage, verifyCalls } = mockResumeInventory(t, [
      ...firstAttempt,
      ...completeInventoryPages,
    ]);
    const result = JSON.parse(await complete('multipart-resume', readPage));
    verifyCalls(1);
    assert.deepEqual(result, {
      statuses: [
        { status: 'resumable', upload_id: inventoryUploadId, parts: [] },
        { status: 'pending', upload_id: inventoryUploadId, parts: confirmed },
        { status: 'resumable', upload_id: inventoryUploadId, parts: confirmed },
      ],
      manifest: confirmed.map(({ number, etag, digest }) => [number, etag, Buffer.from(digest).toString('base64')]),
      version,
    });
  });
}

test('stops after the retry if complete multipart inventories stay empty', async (t) => {
  const emptyPage = [null, () => terminalInventory([])];
  const { readPage, verifyCalls } = mockResumeInventory(t, [emptyPage, emptyPage]);
  await assert.rejects(complete('multipart-resume', readPage), rejectedWith('fixture inventory did not recover'));
  verifyCalls(0);
});

test('stops after the retry if the continuation marker keeps repeating', async (t) => {
  const { readPage, verifyCalls } = mockResumeInventory(t, [...repeatedMarkerPages, ...repeatedMarkerPages]);
  await assert.rejects(complete('multipart-resume', readPage), rejectedWith('fixture inventory did not recover'));
  verifyCalls(0);
});

for (const [name, code, prefix, marker] of [
  ['a missing provider upload', 'NoSuchUpload', [], null],
  ['an unavailable continuation', 'ServiceUnavailable', [[null, firstPartPage]], 1],
]) {
  test(`surfaces ${name} as an unavailable inventory`, async (t) => {
    const unavailable = new Error(code);
    const { readPage, verifyCalls } = mockResumeInventory(t, [
      ...prefix,
      [marker, () => { throw unavailable; }],
    ]);
    await assert.rejects(complete('multipart-resume', readPage), (error) => error === unavailable);
    verifyCalls(0);
  });
}

test('recovers after an inventory continuation fails beyond a confirmed prefix', async (t) => {
  const unavailable = new Error('ServiceUnavailable');
  const readParts = [];
  let interruptions = 0;
  const { confirmed, readPage, verifyCalls } = mockResumeInventory(t, [
    [null, (parts) => {
      readParts.push(parts[0].number);
      return firstPartPage(parts);
    }],
    [1, () => {
      assert.deepEqual(readParts, [1]);
      interruptions += 1;
      throw unavailable;
    }],
    [null, (parts) => {
      readParts.push(parts[0].number);
      return firstPartPage(parts);
    }],
    [1, ([, second]) => {
      readParts.push(second.number);
      return terminalInventory([second]);
    }],
  ]);

  const result = JSON.parse(await complete('multipart-resume-inventory-retry', readPage));
  verifyCalls(1);
  assert.equal(interruptions, 1);
  assert.deepEqual(readParts, [1, 1, 2]);
  assert.deepEqual(result, {
    statuses: [
      { status: 'resumable', upload_id: inventoryUploadId, parts: [] },
      { status: 'unavailable', upload_id: inventoryUploadId, parts: confirmed },
      { status: 'resumable', upload_id: inventoryUploadId, parts: confirmed },
    ],
    manifest: confirmed.map(({ number, etag, digest }) => [number, etag, Buffer.from(digest).toString('base64')]),
    version,
  });
});
