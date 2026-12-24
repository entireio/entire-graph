go2 calls [g run:1 with:2], whose selector is run:with:, but the CALLS edge
targets Guide.run#sig:a147fcdeebcb074f (the one-argument run: method) instead
of run:with: (#sig:cb94b05d51fdf8c2).
