using Tag = Shop.Marker;

namespace Other
{
    public class Tag : System.Attribute {}
}

namespace Shop
{
    public class Marker : System.Attribute {}

    [Tag]
    public class Tagged {}
}
