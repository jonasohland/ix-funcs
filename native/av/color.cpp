#include <ix/av/color.hpp>

#include <stdexcept>

namespace ix::av
{
    namespace
    {
        ColorCoding withWeights(float red, float blue)
        {
            auto coding = ColorCoding{};
            coding.red = red;
            coding.green = 1 - red - blue;
            coding.blue = blue;
            return coding;
        }

        ColorCoding weights(std::uint32_t colorspace)
        {
            switch (colorspace)
            {
                case IX_COLORSPACE_BT601: return withWeights(0.299F, 0.114F);
                case IX_COLORSPACE_BT709: return withWeights(0.2126F, 0.0722F);
                case IX_COLORSPACE_BT2020:
                case IX_COLORSPACE_BT2100: return withWeights(0.2627F, 0.0593F);
                default: throw std::invalid_argument{"the color space is not known"};
            }
        }
    }

    ColorCoding colorCoding(ix_video_format const& format)
    {
        auto coding = weights(format.colorspace);
        switch (format.range)
        {
            case IX_RANGE_NARROW:
                coding.yZero = 64;
                coding.yRange = 876;
                coding.chromaRange = 896;
                break;
            case IX_RANGE_FULL:
            case IX_RANGE_FULLPROTECT:
                coding.yZero = 0;
                coding.yRange = 1023;
                coding.chromaRange = 1023;
                break;
            default: throw std::invalid_argument{"the range is not known"};
        }
        // SDI reserves four code values at both ends.
        auto const reserved = format.range == IX_RANGE_FULL ? 0.0F : 4.0F;
        coding.min = reserved;
        coding.max = 1023 - reserved;
        return coding;
    }
}
