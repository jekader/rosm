# App replay

Build: `sh -c 'exec java -Djava.awt.headless=true -Djosm.cache="$TMPDIR/opencode/josm-cache-$$" -jar /home/jekader/code/josm-rust/dist/josm-custom.jar "$@"' sh`

Passed: 354/356

Fallback rate: not reported by this build

## Distinct differences

| Cases | Id | Where | Kind |
| ---: | --- | --- | --- |
| 2 | `6df3d290` | `stdout` | lines added |
| 2 | `dae662bd` | `stderr` | lines added |
| 1 | `faf9a293` | `status` | 0→timeout |
| 1 | `e9eb9723` | `file test/data/rust-port/multipolygon_inner_outside.geojson` | lines missing |

## Failing cases

### validate-multipolygon-inner-outside

Arguments: `validate --input=test/data/rust-port/multipolygon_inner_outside.osm`

at status (0→timeout)

status:

```diff
expected exit code 0, got timed out
```

at stdout (lines added), line 5, length 762 expected, 563 got

stdout:

```diff
  ⋮
  [..] INFO: Finishing task : Rendering data set... ([..])
  [..] INFO: Open file: [CWD]/test/data/rust-port/multipolygon_inner_outside.osm (936 bytes) completed in [..]
  [..] INFO: Validating test/data/rust-port/multipolygon_inner_outside.osm, saving output to test/data/rust-port/multipolygon_inner_outside.geojson
+ [..] INFO: GET https://api.openstreetmap.org/api/capabilities -> !!! ([..])
  [..] INFO: GET https://api.openstreetmap.org/api/capabilities -> HTTP/1.1 200 ([..]; 493 B)
  [..] INFO: OK
- [..] INFO: Finishing task : Updating ignored errors .../ ([..])
- [..] INFO: Validating test/data/rust-port/multipolygon_inner_outside.osm, saving output to test/data/rust-port/multipolygon_inner_outside.geojson completed in [..]
- [..] INFO: Finishing task : Processing files... ([..])
```

at stderr (lines added), line 1, length 0 expected, 3019 got

stderr:

```diff
+ [..] WARNING: java.net.SocketTimeoutException: Connect timed out
+ java.net.SocketTimeoutException: Connect timed out
+ 	at java.base/sun.nio.ch.NioSocketImpl.timedFinishConnect(NioSocketImpl.java:546)
+ 	at java.base/sun.nio.ch.NioSocketImpl.connect(NioSocketImpl.java:592)
+ 	at java.base/java.net.SocksSocketImpl.connect(SocksSocketImpl.java:351)
+ 	at java.base/java.net.Socket.connect(Socket.java:751)
+ 	at java.base/sun.security.ssl.SSLSocketImpl.connect(SSLSocketImpl.java:304)
+ 	at java.base/sun.net.NetworkClient.doConnect(NetworkClient.java:178)
+ 	at java.base/sun.net.www.http.HttpClient.openServer(HttpClient.java:539)
+ 	at java.base/sun.net.www.http.HttpClient.openServer(HttpClient.java:644)
+ 	at java.base/sun.net.www.protocol.https.HttpsClient.<init>(HttpsClient.java:265)
+ 	at java.base/sun.net.www.protocol.https.HttpsClient.New(HttpsClient.java:378)
+ 	at java.base/sun.net.www.protocol.https.AbstractDelegateHttpsURLConnection.getNewHttpClient(AbstractDelegateHttpsURLConnection.java:196)
+ 	at java.base/sun.net.www.protocol.http.HttpURLConnection.plainConnect0(HttpURLConnection.java:1260)
+ 	at java.base/sun.net.www.protocol.http.HttpURLConnection.plainConnect(HttpURLConnection.java:1146)
+ 	at java.base/sun.net.www.protocol.http.HttpURLConnection.connect(HttpURLConnection.java:1075)
+ 	at java.base/sun.net.www.protocol.https.AbstractDelegateHttpsURLConnection.connect(AbstractDelegateHttpsURLConnection.java:181)
+ 	at java.base/sun.net.www.protocol.https.HttpsURLConnectionImpl.connect(HttpsURLConnectionImpl.java:141)
+ 	at org.openstreetmap.josm.tools.Http1Client.performConnection(Http1Client.java:78)
+ 	at org.openstreetmap.josm.tools.HttpClient.connect(HttpClient.java:162)
+ 	at org.openstreetmap.josm.tools.HttpClient.connect(HttpClient.java:136)
+ 	at org.openstreetmap.josm.tools.HttpClient.connect(HttpClient.java:125)
+ 	at org.openstreetmap.josm.io.OsmApi.sendRequest(OsmApi.java:815)
+ 	at org.openstreetmap.josm.io.OsmApi.sendRequest(OsmApi.java:759)
+ 	at org.openstreetmap.josm.io.OsmApi$CapabilitiesCache.updateData(OsmApi.java:251)
+ 	at org.openstreetmap.josm.io.CacheCustomContent.updateForce(CacheCustomContent.java:131)
+ 	at org.openstreetmap.josm.io.CacheCustomContent.updateForceString(CacheCustomContent.java:143)
+ 	at org.openstreetmap.josm.io.CacheCustomContent.updateIfRequiredString(CacheCustomContent.java:121)
+ 	at org.openstreetmap.josm.io.OsmApi.initialize(OsmApi.java:284)
+ 	at org.openstreetmap.josm.io.OsmApi.initialize(OsmApi.java:263)
+ 	at org.openstreetmap.josm.data.validation.tests.ApiCapabilitiesTest.initialize(ApiCapabilitiesTest.java:36)
+ 	at org.openstreetmap.josm.data.validation.OsmValidator.initializeTests(OsmValidator.java:672)
+ 	at org.openstreetmap.josm.data.validation.OsmValidator.initializeTests(OsmValidator.java:658)
+ 	at org.openstreetmap.josm.data.validation.ValidatorCLI.processFile(ValidatorCLI.java:280)
+ 	at org.openstreetmap.josm.data.validation.ValidatorCLI.processArguments(ValidatorCLI.java:187)
+ 	at org.openstreetmap.josm.gui.MainApplication.main(MainApplication.java:758)
+ 
```

at file test/data/rust-port/multipolygon_inner_outside.geojson (lines missing), line 1, length 2425 expected, 0 got

file test/data/rust-port/multipolygon_inner_outside.geojson:

```diff
- {"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"Inner","@id":"[..]","@relations":[],"message":"missing tag","description":"incomplete object: only name","code":-985497517,"fixable":false,"severity":"Warnings","severityInteger":2,"test":"Tag checker (MapCSS based)"},"geometry":{"type":"LineString","coordinates":[[20.00000000000,11.00000000000],[20.00100000000,11.00000000000],[20.00100000000,11.00100000000],[20.00000000000,11.00100000000],[20.00000000000,11.00000000000]]}}]}
- {"type":"FeatureCollection","features":[{"type":"Feature","properties":{"type":"multipolygon","building":"yes","@id":"[..]","message":"Role verification problem","description":"Role for '‎Inner‎ (4 nodes)‌' should be 'outer'","code":220836375,"fixable":false,"severity":"Errors","severityInteger":1,"test":"Multipolygon"},"geometry":{"type":"MultiPolygon","coordinates":[[[[20.00000000000,10.00000000000],[20.00200000000,10.00000000000],[20.00200000000,10.00200000000],[20.00000000000,10.00200000000],[20.00000000000,10.00000000000]],[[20.00000000000,11.00100000000],[20.00100000000,11.00100000000],[20.00100000000,11.00000000000],[20.00000000000,11.00000000000],[20.00000000000,11.00100000000]]]]}},{"type":"Feature","properties":{"name":"Inner","@id":"[..]","@relations":[]},"geometry":{"type":"LineString","coordinates":[[20.00000000000,11.00000000000],[20.00100000000,11.00000000000],[20.00100000000,11.00100000000],[20.00000000000,11.00100000000],[20.00000000000,11.00000000000]]}}]}
- {"type":"FeatureCollection","features":[{"type":"Feature","properties":{"type":"multipolygon","building":"yes","@id":"[..]","message":"Multipolygon inner way is outside","code":220836375,"fixable":false,"severity":"Errors","severityInteger":1,"test":"Multipolygon"},"geometry":{"type":"MultiPolygon","coordinates":[[[[20.00000000000,10.00000000000],[20.00200000000,10.00000000000],[20.00200000000,10.00200000000],[20.00000000000,10.00200000000],[20.00000000000,10.00000000000]],[[20.00000000000,11.00100000000],[20.00100000000,11.00100000000],[20.00100000000,11.00000000000],[20.00000000000,11.00000000000],[20.00000000000,11.00100000000]]]]}},{"type":"Feature","properties":{"name":"Inner","@id":"[..]","@relations":[]},"geometry":{"type":"LineString","coordinates":[[20.00000000000,11.00000000000],[20.00100000000,11.00000000000],[20.00100000000,11.00100000000],[20.00000000000,11.00100000000],[20.00000000000,11.00000000000]]}}]}
```

### validate-multipolygon-no-style

Arguments: `validate --input=test/data/rust-port/multipolygon_no_style.osm`

at stdout (lines added), line 5, length 732 expected, 863 got

stdout:

```diff
  ⋮
  [..] INFO: Finishing task : Rendering data set... ([..])
  [..] INFO: Open file: [CWD]/test/data/rust-port/multipolygon_no_style.osm (536 bytes) completed in [..]
  [..] INFO: Validating test/data/rust-port/multipolygon_no_style.osm, saving output to test/data/rust-port/multipolygon_no_style.geojson
+ [..] INFO: GET https://api.openstreetmap.org/api/capabilities -> !!! ([..])
  [..] INFO: GET https://api.openstreetmap.org/api/capabilities -> HTTP/1.1 200 ([..]; 493 B)
  [..] INFO: OK
  [..] INFO: Finishing task : Updating ignored errors .../ ([..])
  [..] INFO: Validating test/data/rust-port/multipolygon_no_style.osm, saving output to test/data/rust-port/multipolygon_no_style.geojson completed in [..]
+ [..] INFO: Progress of task : Processing files... is 0% ([..])
  [..] INFO: Finishing task : Processing files... ([..])
```

at stderr (lines added), line 1, length 0 expected, 3019 got

stderr:

```diff
+ [..] WARNING: java.net.SocketTimeoutException: Connect timed out
+ java.net.SocketTimeoutException: Connect timed out
+ 	at java.base/sun.nio.ch.NioSocketImpl.timedFinishConnect(NioSocketImpl.java:546)
+ 	at java.base/sun.nio.ch.NioSocketImpl.connect(NioSocketImpl.java:592)
+ 	at java.base/java.net.SocksSocketImpl.connect(SocksSocketImpl.java:351)
+ 	at java.base/java.net.Socket.connect(Socket.java:751)
+ 	at java.base/sun.security.ssl.SSLSocketImpl.connect(SSLSocketImpl.java:304)
+ 	at java.base/sun.net.NetworkClient.doConnect(NetworkClient.java:178)
+ 	at java.base/sun.net.www.http.HttpClient.openServer(HttpClient.java:539)
+ 	at java.base/sun.net.www.http.HttpClient.openServer(HttpClient.java:644)
+ 	at java.base/sun.net.www.protocol.https.HttpsClient.<init>(HttpsClient.java:265)
+ 	at java.base/sun.net.www.protocol.https.HttpsClient.New(HttpsClient.java:378)
+ 	at java.base/sun.net.www.protocol.https.AbstractDelegateHttpsURLConnection.getNewHttpClient(AbstractDelegateHttpsURLConnection.java:196)
+ 	at java.base/sun.net.www.protocol.http.HttpURLConnection.plainConnect0(HttpURLConnection.java:1260)
+ 	at java.base/sun.net.www.protocol.http.HttpURLConnection.plainConnect(HttpURLConnection.java:1146)
+ 	at java.base/sun.net.www.protocol.http.HttpURLConnection.connect(HttpURLConnection.java:1075)
+ 	at java.base/sun.net.www.protocol.https.AbstractDelegateHttpsURLConnection.connect(AbstractDelegateHttpsURLConnection.java:181)
+ 	at java.base/sun.net.www.protocol.https.HttpsURLConnectionImpl.connect(HttpsURLConnectionImpl.java:141)
+ 	at org.openstreetmap.josm.tools.Http1Client.performConnection(Http1Client.java:78)
+ 	at org.openstreetmap.josm.tools.HttpClient.connect(HttpClient.java:162)
+ 	at org.openstreetmap.josm.tools.HttpClient.connect(HttpClient.java:136)
+ 	at org.openstreetmap.josm.tools.HttpClient.connect(HttpClient.java:125)
+ 	at org.openstreetmap.josm.io.OsmApi.sendRequest(OsmApi.java:815)
+ 	at org.openstreetmap.josm.io.OsmApi.sendRequest(OsmApi.java:759)
+ 	at org.openstreetmap.josm.io.OsmApi$CapabilitiesCache.updateData(OsmApi.java:251)
+ 	at org.openstreetmap.josm.io.CacheCustomContent.updateForce(CacheCustomContent.java:131)
+ 	at org.openstreetmap.josm.io.CacheCustomContent.updateForceString(CacheCustomContent.java:143)
+ 	at org.openstreetmap.josm.io.CacheCustomContent.updateIfRequiredString(CacheCustomContent.java:121)
+ 	at org.openstreetmap.josm.io.OsmApi.initialize(OsmApi.java:284)
+ 	at org.openstreetmap.josm.io.OsmApi.initialize(OsmApi.java:263)
+ 	at org.openstreetmap.josm.data.validation.tests.ApiCapabilitiesTest.initialize(ApiCapabilitiesTest.java:36)
+ 	at org.openstreetmap.josm.data.validation.OsmValidator.initializeTests(OsmValidator.java:672)
+ 	at org.openstreetmap.josm.data.validation.OsmValidator.initializeTests(OsmValidator.java:658)
+ 	at org.openstreetmap.josm.data.validation.ValidatorCLI.processFile(ValidatorCLI.java:280)
+ 	at org.openstreetmap.josm.data.validation.ValidatorCLI.processArguments(ValidatorCLI.java:187)
+ 	at org.openstreetmap.josm.gui.MainApplication.main(MainApplication.java:758)
+ 
```
