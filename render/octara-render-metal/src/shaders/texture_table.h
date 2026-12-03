#pragma once

struct MediaSampling {
    uint chroma;
    uint flags;
};

struct TextureTable {
    array<texture2d<half>, 16384> textures;
    array<MediaSampling, 16384> media;
};
static_assert(__builtin_offsetof(TextureTable, media) == 16384 * 8, "bindless metadata offset");
