{-# LANGUAGE LambdaCase #-}
-- Valid Haskell constructs that the pinned grammar must keep.
-- pin: class Describe
-- pin: function add
-- pin: function area
-- pin: function describe
-- pin: method Describe.describe
-- pin: type Shape
-- pin: type Wrapper
module Pin.Ledger (Shape (..), area, add) where

import Data.List (sortOn)

data Shape = Circle Double | Square Double
  deriving (Show, Eq)

newtype Wrapper a = Wrapper { unwrap :: a }

class Describe a where
  describe :: a -> String

instance Describe Shape where
  describe = show

area :: Shape -> Double
area = \case
  Circle r -> 3.14 * r * r
  Square s -> s * s

add :: Int -> Int -> Int
add x y = x + y
