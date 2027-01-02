# Caching

The HTTP client of each platform caches responses as they come from the server, before they are decoded.
Sources marked `volatile` in the style always go to the server.

## Native

`ReqwestHttpClient` caches only when the host gives it a directory. It then keeps responses on disk, and
the last ones, up to 1 MiB, in memory. A response on disk is used without asking the server again, even
when its HTTP headers say that it is out of date.

## Browser

`WHATWGFetchHttpClient` uses `fetch`, so the browser's own HTTP cache works as the headers ask. The client
also keeps up to 1 MiB of responses in memory. It can store responses in the browser's Cache Storage for
use without a network, but this is off by default.

## Shared requests

In native builds and multithreaded browser builds, one `SharedLoader` serves the map and its workers. When
several of them ask for the same bytes at once, it sends one request.

In the default, single-threaded browser build, each worker runs its own copy of the WebAssembly module,
with a loader and a memory cache of its own. Workers that need the same file each call `fetch` for it, so
only the browser's HTTP cache can save a request. The header, directories and metadata of a PMTiles archive
are the exception: the page fetches them on behalf of all workers and shares the result.

## Offline maps

A native host can download regions into a `SqliteOfflineStore`, or read tiles from a local
`mbtiles://` archive. Both need the `sqlite` feature.
