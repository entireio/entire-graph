module Geo.Use where

import Geo.Shapes (Shape(..))
import qualified Geo.Shapes as S
import Extra hiding (Square)

make :: Double -> Shape
make r = Circle r

makeSquare :: Shape
makeSquare = S.Square 2

size :: Shape -> Double
size s = case s of
  Circle r -> r
  _ -> 0
