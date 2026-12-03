class OctaraPcmCapture extends AudioWorkletProcessor {
    samples = new Float32Array(2048);
    buffered = 0;

    process(inputs) {
        const input = inputs[0]?.[0];
        if (!input) return true;

        for (let offset = 0; offset < input.length;) {
            const count = Math.min(input.length - offset, this.samples.length - this.buffered);
            this.samples.set(input.subarray(offset, offset + count), this.buffered);
            this.buffered += count;
            offset += count;

            if (this.buffered === this.samples.length) {
                this.port.postMessage(this.samples);
                this.buffered = 0;
            }
        }
        return true;
    }
}

registerProcessor("octara-pcm-capture", OctaraPcmCapture);
