import { client, ok, type Schemas } from '#lib/api.ts';

/** Builds an export on the server, then hands the file to the browser as a download. */
export async function makeAndDownload(body: Schemas['ExportIn']): Promise<Schemas['ExportOut']> {
	const made = await ok(client.POST('/exports', { body }));
	const blob = await ok(client.GET('/exports/{id}/file', { params: { path: { id: made.id } }, parseAs: 'blob' }));
	const href = URL.createObjectURL(blob);
	Object.assign(document.createElement('a'), { href, download: made.filename }).click();
	setTimeout(() => URL.revokeObjectURL(href), 10_000);
	return made;
}
