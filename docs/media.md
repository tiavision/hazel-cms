# Media

Files are uploaded into one media library shared by all collections, and stored by their
SHA-256 (`media/ab/cd/<hash>`): the same bytes uploaded twice are kept once. They go into the
data directory's `media/` folder, or into S3 (or an S3-compatible store):

```toml
[cms.media]
max_size_mb = 20
opaque_max_size_mb = 0      # for `?opaque=true` uploads, see below; 0 is the same as max_size_mb
allowed_types = ["image/png", "image/jpeg", "image/gif", "image/webp", "image/avif", "application/pdf"]

[cms.media.s3]          # leave out to use media_dir
bucket = "my-cms"
region = "eu-central-1"
# endpoint = "http://localhost:9000"   # S3-compatible stores, without the bucket; path_style = true for most
# prefix = "cms/media"
# Credentials: access_key_id / secret_access_key here, or the usual AWS_* variables.
```

With `path_style = true` the bucket is part of the path (`endpoint/my-cms/…`), without it part of the host
(`my-cms.endpoint/…`). The credentials need `s3:GetObject`, `s3:PutObject`, `s3:DeleteObject` and
`s3:AbortMultipartUpload` on the objects, and `s3:ListBucket` on the bucket: without that one, S3 answers "forbidden" for a
file that is not there yet, and every upload fails.

- **Types.** An upload's type is read from its bytes, never from the client's header or
  filename, and must be on `allowed_types` (`image/*` allows a family). SVG and HTML can be
  allowed, but are always served as downloads.
- **Files of any kind.** With `application/octet-stream` on `allowed_types` (it has to be named; `*/*` does not include it),
  an upload to `/admin/api/media?opaque=true` is stored as it is: hazel-cms does not look into it, so a format it does not know
  is accepted. Such a file has the type `application/octet-stream`, is always a download, has no resized copies, and
  **a photo stored this way keeps its location**. Everyone who may upload may ask for it. A media field takes these files with
  `x-cms-media: application/octet-stream`. Without `?opaque=true` an upload is checked as ever. An import stores the files its texts
  use this way when they are of another type or larger than `max_size_mb`; pictures of such a type or size are left out.
- **Large files.** A file that is looked into is held in memory while that lasts, so `max_size_mb` should stay small. One uploaded with
  `?opaque=true` goes to disk as it comes, so `opaque_max_size_mb` can be much larger. Every file is sent in pieces as it is read.
- **Uploads in parts.** Such a file can also come in several requests, so that a connection that breaks costs only the part under
  way, a proxy's limit for one request does not matter, and a client can make the file while it sends it:
  1. `POST /admin/api/media/uploads` with `{"filename": "film.mp4", "size": 734003200}` answers with the upload's `id` and `max_part`
     (8 MB). `size` is checked against `opaque_max_size_mb`.
  2. `PATCH /admin/api/media/uploads/{id}` with the next bytes as the body and `Upload-Offset`, the byte they begin with, answers with
     the new `offset`. A part counts once it is all there. After a broken connection `GET` says where to go on, and a part sent
     twice is a 409 `upload_offset` that says so, too.
  3. `POST /admin/api/media/uploads/{id}/finish` answers as an upload in one request does, also when it is asked again.

  A file for a space names it (`?space=`) in each of these. `DELETE` gives an upload up. One without a new part for an hour is
  forgotten, and so are all when the CMS restarts: which there are is kept in memory, what has come of them in a file without a name
  beside the database. A person can have 16 under way; another one ends the one that has waited longest.
- **Location.** An uploaded picture loses the position it was taken at (GPS, in its EXIF and XMP data), since the file
  becomes public with the entry that uses it. Every other byte stays: the picture, its colour profile, copyright and camera
  data. Files uploaded by an earlier version, and those an import brings along, stay as they are.
- **Serving.** Files are served with `X-Content-Type-Options: nosniff`, a
  `Content-Disposition` (inline only for raster images, PDF, audio and video), a sandboxing
  `Content-Security-Policy` and the hash as `ETag`. A `Range` request gets that part of the file, so a download that
  broke off can go on.
- **Who can fetch a file.** A file is public once a published entry of a public model refers to it, or a
  [public page](spaces.md#public-pages) of the space it belongs to. Until then
  only people who can see it in the media library can fetch it. `public_api_key_required` does not
  cover public files or `/img`, so that pages can show them.
- **References.** A media field (`x-cms-media: image/*`) holds a media id. On save, the id must
  exist and have an accepted type. Markdown refers to a file by its URL: the editor's
  "Insert file" puts `![alt](/media/<id>/<name>)` at the cursor, and a file that is pasted or dropped into the text is uploaded and goes in
  the same way (without an alt text, which "Describe" at the picture adds). Deleting a file that an entry
  still uses, in its draft or its published copy, is refused with the list of those entries.
- **Unused files** stay in the library, unless `delete_unused_after_days` in `[cms.media]` is set (`0`, the default, is off):
  then a file is deleted once no entry has used it for that many days, whether its entry was deleted for good or it was uploaded and
  never used. An entry, also one in the [trash](editing.md#trash), uses the files in its draft, its published copy, every version in its history, and what people are
  typing into it. The days are for texts that are open somewhere and not saved yet. Leave it off if anything outside
  the CMS links to its files. In Rust: `CmsBuilder::delete_unused_media_after`.
- **Roles.** Admins and editors manage every file. Authors upload, and edit or delete only
  their own uploads. Viewers only look. API keys need `write:media` (or `write:*`), or to upload only, `draft:media` (or `draft:*`).
- **Collection limits.** Someone limited to some collections sees, in the library and by URL, the files
  that entries of those collections use (in a draft or a published copy), and their own uploads. Any other
  file is a 404 for them, unless it is public, and a save that names one is refused. The same goes for an
  API key with only `write:<collection>` scopes. A new upload by someone else shows once an entry uses it.
- **Files of a space.** An upload to `/admin/api/media?space={space}` belongs to that space: its members see
  and fetch it, its owners and editors change and delete it, and nothing outside the space can use it. A member
  limited to some collections gets these files only if one of those collections is kept in shared spaces.
  `space=home`, or the form field `personal=true`, keeps it to the uploader. A shared file used in a space can
  still be deleted by others, who are not told about that use.

The admin has a media library page (upload by choosing or dropping files, alt text, usage,
delete) and a picker that media fields and Markdown fields open.

## Image sizes

`GET /img?url=<media url>&w=<width>` returns a resized copy of an image in the media library,
and `&h=<height>&fit=cover` a crop of it, cut from the centre. The shape is the one sinter's
`images.remote` expects, so a sinter site gets `srcset`s of CMS images with no code of its own:

```js
sinter({ images: { remote: {
  url: 'https://cms.example.com/img?url={url}&w={w}&q={q}',
  cover: 'https://cms.example.com/img?url={url}&w={w}&h={h}&fit=cover&q={q}',
  origins: ['https://cms.example.com'],   // or 'self' when the site and the CMS share a host
} } })
```

- **Only this CMS's media.** `url` is a `/media/<id>/…` URL of this CMS (root-relative or
  absolute); nothing is fetched from elsewhere. Who may fetch the file may fetch its sizes.
- **Sizes.** The width rounds up to the next of 64, 96, 128, 192, 256, 320, 384, 480, 640, 768,
  960, 1200, 1440, 1920, 2560, 3840 (sinter's fluid widths, steps for small boxes, and one for 4K screens), and never past
  the original's width, so each image has a bounded number of sizes.
- **Formats and quality are sinter's.** On upload, a JPEG, PNG or WebP image is analysed as
  sinter's build analyses static images: a PNG whose lossless WebP costs over twice its AVIF is
  a `photo`, other PNGs are `graphic`s, JPEG and WebP are photos; the dominant colour
  (`color`, for a placeholder) and alpha are read too. The media APIs return `kind` and `color`.
  A photo is sent as AVIF (quality 60) to browsers that accept it, else JPEG (82; PNG with
  alpha); a graphic as lossless WebP, else PNG. `q` is accepted but not used; `quality=high`,
  for photos shown for their own sake, makes AVIF at quality 90 and JPEG at 92, with two to three times the bytes.
  Sizes are sRGB: colours of a photo with another profile (Display P3, Adobe RGB) are converted. The original keeps its profile.
  GIF, AVIF and SVG files are redirected to the file as it is.
- **Sizes made ahead.** A size is made when it is first asked for, and that visitor waits for it. An upload can say which sizes will
  be needed: `POST /admin/api/media?prepare=480,1440x810` (up to 8, each a width, or a width and a height to crop to). The answer does
  not wait for them; they are made in the background, one after another, as AVIF (graphics as WebP), and are the same that
  `/img?url=…&w=480` and `/img?url=…&w=1440&h=810&fit=cover` return. What is not ready yet, and JPEG and PNG for older browsers, is
  made when it is asked for. So is what was still to be made when the server stopped.
- **Caching.** Each size is encoded once (at most two at a time) and stored in the media storage
  next to the original; at most 100 per image are stored. Responses carry `Vary: Accept` and an
  `ETag`; once public, `Cache-Control: public, max-age=31536000, immutable`; for a file of a space an hour, as sharing
  can be stopped. The sizes are
  deleted with the last media item holding their original.
