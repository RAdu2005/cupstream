package gateway

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

const av1Offer = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 45 96\r\na=rtpmap:45 AV1/90000\r\na=rtpmap:96 H264/90000\r\n"

func (f *fixture) videoCodec(t *testing.T, st Started) string {
	t.Helper()
	ls, ok := f.gw.Stream(st.Stream.ID)
	if !ok {
		t.Fatal("the stream ended")
	}
	return ls.VideoCodec
}

// publishOffer publishes st with this offer through the gateway.
func (f *fixture) publishOffer(t *testing.T, st Started, offer string) {
	t.Helper()
	req := httptest.NewRequest(http.MethodPost, "/api/streams/"+st.Stream.ID+"/whip", strings.NewReader(offer))
	req.SetPathValue("id", st.Stream.ID)
	req.Header.Set("Content-Type", "application/sdp")
	req.Header.Set("Authorization", "Bearer "+st.Token)
	rec := httptest.NewRecorder()
	f.gw.HandleTokenPublish(rec, req)
	if rec.Code != http.StatusCreated {
		t.Fatalf("publish = %d %s", rec.Code, rec.Body)
	}
}

func TestVideoCodec(t *testing.T) {
	f := newLowFixture(t)
	st, err := f.gw.Start(context.Background(), StartRequest{User: f.user, Source: SourceApp, LinkFallback: true})
	if err != nil {
		t.Fatal(err)
	}
	if c := f.videoCodec(t, st); c != "" {
		t.Fatalf("codec before publishing = %q", c)
	}
	f.publishOffer(t, st, av1Offer)
	f.reconcile(t)
	if c := f.videoCodec(t, st); c != "av1" {
		t.Fatalf("codec = %q, want av1", c)
	}

	// A browser without AV1 is refused with a clear error, before MediaMTX
	// sees its offer; its low-quality version is H.264.
	rec := httptest.NewRecorder()
	req := httptest.NewRequest(http.MethodPost, "/api/streams/"+st.Stream.ID+"/whep?paused=true", strings.NewReader(testOffer))
	req.SetPathValue("id", st.Stream.ID)
	req.Header.Set("Content-Type", "application/sdp")
	f.gw.Play(rec, req, "")
	if rec.Code != http.StatusUnsupportedMediaType || errorCode(t, rec) != CodeUnsupportedCodec || !strings.Contains(rec.Body.String(), "AV1") {
		t.Fatalf("play without AV1 = %d %s", rec.Code, rec.Body)
	}
	if n := len(f.mtx.Sessions("s/" + st.Stream.ID)); n != 1 {
		t.Fatalf("%d sessions on the path, want the publisher's alone", n)
	}
	f.postLow(t, st, http.StatusCreated)
	f.reconcile(t)
	f.play(t, st, "", "quality=low", http.StatusCreated)

	// A browser with AV1 plays the stream itself.
	rec = httptest.NewRecorder()
	req = httptest.NewRequest(http.MethodPost, "/api/streams/"+st.Stream.ID+"/whep", strings.NewReader(av1Offer))
	req.SetPathValue("id", st.Stream.ID)
	req.Header.Set("Content-Type", "application/sdp")
	f.gw.Play(rec, req, "")
	if rec.Code != http.StatusCreated {
		t.Fatalf("play with AV1 = %d %s", rec.Code, rec.Body)
	}

	// A new publisher replaces the codec.
	f.publishOffer(t, st, testOffer)
	if c := f.videoCodec(t, st); c != "h264" {
		t.Fatalf("codec after an H.264 publisher = %q", c)
	}
	f.play(t, st, "", "", http.StatusCreated)
}

func TestVideoCodecAfterRestart(t *testing.T) {
	f := newFixture(t)
	st, err := f.gw.Start(context.Background(), StartRequest{User: f.user, Source: SourceApp, LinkFallback: true})
	if err != nil {
		t.Fatal(err)
	}
	f.publishOffer(t, st, av1Offer)

	// The new process learns the codec from MediaMTX's path list.
	f.gw = f.newGateway()
	if err := f.gw.Restore(context.Background()); err != nil {
		t.Fatal(err)
	}
	if c := f.videoCodec(t, st); c != "" {
		t.Fatalf("codec before reconciling = %q", c)
	}
	f.reconcile(t)
	if c := f.videoCodec(t, st); c != "av1" {
		t.Fatalf("codec after reconciling = %q, want av1", c)
	}
}
