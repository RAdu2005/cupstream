package gateway

import (
	"net/http"

	"github.com/RAdu2005/cupstream/server/internal/mediamtx"
)

// Video codecs (docs/low-quality.md#video-codecs). MediaMTX does not transcode
// a stream, so its viewers must decode what the sender sends: H.264 plays
// everywhere, AV1 only on some browsers and devices. The gateway learns a
// stream's codec from MediaMTX's answer to its publisher (or, after a
// restart, from MediaMTX's path list), tells viewers, and refuses a viewer
// whose offer cannot receive it, so that the player can play the
// low-quality version, always H.264, instead.

// CodeUnsupportedCodec refuses a publisher that offers only video codecs
// viewers cannot be relied on to decode, and a viewer whose browser cannot
// decode the stream's video.
const CodeUnsupportedCodec = "unsupported_codec"

// codecLabels are the names people know codecs by, for messages.
var codecLabels = map[string]string{"h264": "H.264", "vp8": "VP8", "vp9": "VP9", "av1": "AV1"}

// setVideoCodecLocked records the video codec of a stream's publisher.
func (g *Gateway) setVideoCodecLocked(s *liveStream, codec string) {
	if s.videoCodec == codec {
		return
	}
	s.videoCodec = codec
	g.changed()
}

// published records the video codec of a stream's new publisher, from
// MediaMTX's answer to it.
func (g *Gateway) published(streamID, answer string) {
	g.mu.Lock()
	defer g.mu.Unlock()
	if s := g.streams[streamID]; s != nil {
		g.setVideoCodecLocked(s, answerVideoCodec(answer))
	}
}

// pathVideoCodec returns the video codec of a MediaMTX path's tracks, or ""
// when it has none that viewers are told about.
func pathVideoCodec(p mediamtx.Path) string {
	for _, t := range p.Tracks {
		if c := videoCodecName(t.Codec); c != "" {
			return c
		}
	}
	return ""
}

// refuseCodec answers a viewer of the stream itself whose offer cannot
// receive its video codec, and reports whether it did.
func (g *Gateway) refuseCodec(w http.ResponseWriter, streamID, offer string) bool {
	g.mu.Lock()
	codec := ""
	if s := g.streams[streamID]; s != nil {
		codec = s.videoCodec
	}
	g.mu.Unlock()
	if codec == "" || offersVideoCodec(offer, codec) {
		return false
	}
	writeErr(w, http.StatusUnsupportedMediaType, CodeUnsupportedCodec, "this stream is in "+codecLabels[codec]+", which your browser cannot play")
	return true
}
