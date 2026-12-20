namespace Data
{
    public interface IStore
    {
        void Save(int x);
    }

    public interface IArchive
    {
        void Save(int x);
    }

    public class FileStore : IStore, IArchive
    {
        void IStore.Save(int x) { }

        void IArchive.Save(int x) { }
    }

    public class Users
    {
        public void UseStore(IStore s)
        {
            s.Save(1);
        }

        public void UseArchive(IArchive a)
        {
            a.Save(2);
        }
    }
}
