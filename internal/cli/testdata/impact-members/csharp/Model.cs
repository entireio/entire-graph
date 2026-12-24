namespace Shop
{
    public class Customer
    {
        public const int Max = 3;
        public string Name;
    }

    public class AuditedAttribute : System.Attribute { }

    [Audited]
    public class Order
    {
        private Customer buyer;
        public Customer Owner { get; set; }

        [Audited]
        public int Limit()
        {
            return Customer.Max;
        }
    }

    public class Tag { }

    public class Repo
    {
        public System.Collections.Generic.List<Tag> Load()
        {
            return new System.Collections.Generic.List<Tag>();
        }
    }
}
